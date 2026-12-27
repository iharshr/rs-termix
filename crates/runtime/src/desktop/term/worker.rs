//! One thread for each terminal. It owns the core and the rasteriser, so the UI
//! thread never parses, draws or waits. See sections 3 and 4 of the terminal
//! contract.
use super::fallback::{Answer, Fallback};
use rs_termix_term::{
    Cell, Core, DEFAULT_SCROLLBACK, Fonts, Link, MAX_COLUMNS, MAX_ROWS, MIN_COLUMNS, MIN_ROWS,
    Modes, PIECE, Palette, Raster, Scroll, Select, Size, Step, View,
};
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// Logical em, and the limits of the setting.
pub(in super::super) const FONT_PX: f32 = 13.0;
pub(in super::super) const FONT_MIN: f32 = 9.0;
pub(in super::super) const FONT_MAX: f32 = 24.0;
const INTERVAL: Duration = Duration::from_micros(16_667);
/// Bytes of pixels from which repaints in a row are held to 30 a second.
const LARGE: usize = 4_000_000 * 3;
const RESIZE_QUIET: Duration = Duration::from_millis(60);
const BLINK: Duration = Duration::from_millis(530);
const BLINK_STOPS: Duration = Duration::from_secs(10);
/// The cursor line, for a screen reader, at most this often.
const LINE_EVERY: Duration = Duration::from_millis(500);
/// Threads that were told to end. Joined at shutdown.
static RETIRED: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

pub(in super::super) type Buffer = SharedPixelBuffer<Rgb8Pixel>;
/// Answers to the queries of the program. A full queue drops them.
pub(in super::super) type Reply = Box<dyn Fn(Vec<u8>) + Send>;

pub(in super::super) enum Command {
    Attach {
        output: mpsc::Receiver<Vec<u8>>,
        reply: Reply,
    },
    /// Our own messages.
    Print(Vec<u8>),
    /// Physical pixels of the grid area.
    Size {
        width: u32,
        height: u32,
        scale: f32,
    },
    Show(bool),
    /// The UI has taken the last frame.
    Shown,
    Focus(bool),
    /// False when motion is reduced.
    Blink(bool),
    Scroll(Scroll),
    /// The user typed: back to the bottom, and the selection goes, except for
    /// Escape, which does nothing in the app.
    Typed {
        escape: bool,
    },
    ResetColors,
    /// Logical em of the text.
    Font(f32),
    Select(Select),
    /// The selected text, or the visible screen without a selection.
    Copy(Box<dyn FnOnce(Copied) + Send>),
    /// The selected text, if any.
    Selection(Box<dyn FnOnce(Option<String>) + Send>),
    ClearScrollback,
    Reset,
    /// Lines of history.
    Scrollback(usize),
    /// Looks for the text, or steps to the next match of it. `older` is up.
    Find {
        text: String,
        older: bool,
    },
    FindEnd,
    /// The link at a cell, or without one the last link on the screen.
    LinkAt {
        at: Option<Cell>,
        reply: Box<dyn FnOnce(Option<Link>) + Send>,
    },
    /// Underlines the link under the pointer. Answered with `Update::Hover`.
    Hover(Option<Cell>),
    /// The visible text.
    Text(Box<dyn FnOnce(String) + Send>),
    /// Everything that was queued before is processed and drawn.
    #[cfg(test)]
    Flush(std::sync::mpsc::Sender<()>),
}

pub(in super::super) struct Copied {
    pub(in super::super) text: String,
    pub(in super::super) selection: bool,
}

pub(in super::super) enum Update {
    Frame(Frame),
    /// The grid changed, so the server has to be told.
    Resized(u16, u16),
    /// Output while hidden, told once until the terminal is shown again.
    Output,
    /// All output of the session was processed.
    Closed,
    /// Chosen by the server: shown as text only.
    Title(Option<String>),
    Bell,
    /// The address under the pointer, or none.
    Hover(Option<String>),
    /// Output arrived while the view is scrolled back, or no longer so.
    Below(bool),
}

#[derive(Default)]
pub(in super::super) struct Frame {
    /// Columns and rows.
    pub(in super::super) grid: (u16, u16),
    /// Physical pixels.
    pub(in super::super) cell: (u32, u32),
    /// Changed rows only.
    pub(in super::super) rows: Vec<(u16, Buffer)>,
    pub(in super::super) cursor: (u16, u16),
    /// Lines from the bottom, and lines of history.
    pub(in super::super) scroll: (usize, usize),
    /// Number of the current match and the matches, while searching.
    pub(in super::super) found: (usize, usize),
    /// Text of the cursor line, for accessibility.
    pub(in super::super) line: String,
}

/// The UI thread holds this. Dropping it ends the worker.
pub(in super::super) struct Terminal {
    commands: Option<mpsc::UnboundedSender<Command>>,
    modes: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl Terminal {
    /// `None` if the system has no thread left. Has to be called inside of the
    /// Tokio runtime that drives the worker.
    pub(in super::super) fn start(
        palette: Palette,
    ) -> Option<(Self, mpsc::UnboundedReceiver<Update>)> {
        Self::start_with(palette, Fallback::system())
    }

    fn start_with(
        palette: Palette,
        fallback: Fallback,
    ) -> Option<(Self, mpsc::UnboundedReceiver<Update>)> {
        sweep();
        let runtime = tokio::runtime::Handle::current();
        let (commands, receiver) = mpsc::unbounded_channel();
        let (updates, received) = mpsc::unbounded_channel();
        let modes = Arc::new(AtomicU32::new(0));
        let published = modes.clone();
        let thread = std::thread::Builder::new()
            .name("terminal".into())
            // There can be 32 of them, and nothing here recurses.
            .stack_size(512 * 1024)
            .spawn(move || {
                let worker = Worker::new(palette, fallback, updates, published);
                runtime.block_on(worker.run(receiver));
            })
            .ok()?;
        let terminal = Self {
            commands: Some(commands),
            modes,
            thread: Some(thread),
        };
        Some((terminal, received))
    }

    pub(in super::super) fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    /// As of the last piece of output.
    pub(in super::super) fn modes(&self) -> Modes {
        Modes::from_bits(self.modes.load(Ordering::Acquire))
    }
}

impl Drop for Terminal {
    /// Does not wait: the thread ends after at most one piece or one drawing.
    fn drop(&mut self) {
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            retired().push(thread);
        }
    }
}

fn retired() -> std::sync::MutexGuard<'static, Vec<JoinHandle<()>>> {
    RETIRED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sweep() {
    retired().retain(|thread| !thread.is_finished());
}

/// At shutdown, before the runtime goes: a worker that polls one of its timers
/// afterwards would panic.
pub(in super::super) fn join_workers() {
    let mut threads = std::mem::take(&mut *retired());
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        threads.retain(|thread| !thread.is_finished());
        if threads.is_empty() {
            return;
        }
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    log::warn!("{} terminal threads did not end in time", threads.len());
}

/// What the last frame said, besides its rows.
#[derive(Default, PartialEq)]
struct Sent {
    grid: (u16, u16),
    cell: (u32, u32),
    cursor: (u16, u16),
    scroll: (usize, usize),
    found: (usize, usize),
    line: String,
}

struct Worker {
    core: Core,
    raster: Raster,
    view: View,
    /// Two buffers for each row, and which one is next: Slint still holds the
    /// other one.
    buffers: Vec<([Buffer; 2], bool)>,
    updates: mpsc::UnboundedSender<Update>,
    modes: Arc<AtomicU32>,
    output: Option<mpsc::Receiver<Vec<u8>>>,
    reply: Option<Reply>,
    /// Output that is not processed yet, from `at` on.
    pending: Vec<u8>,
    at: usize,
    visible: bool,
    /// The last frame was not taken yet.
    awaiting: bool,
    /// Draw even if the core has nothing new.
    force: bool,
    /// Not before this.
    next_frame: Instant,
    /// The size to apply, and when.
    size: Option<((u32, u32, f32), Instant)>,
    sized: bool,
    told_output: bool,
    sent: Sent,
    line_at: Instant,
    line_due: Option<Instant>,
    focused: bool,
    blink: bool,
    cursor_on: bool,
    blink_at: Option<Instant>,
    typed: Instant,
    font_px: f32,
    /// Physical pixels and scale of the grid area, as last applied.
    last_size: Option<(u32, u32, f32)>,
    fallback: Fallback,
    /// Where the font thread answers, and the questions without an answer.
    fonts_tx: mpsc::UnboundedSender<Answer>,
    fonts_rx: mpsc::UnboundedReceiver<Answer>,
    asked: usize,
    /// Rows that were drawn without a character whose face was not known yet.
    incomplete: Vec<u16>,
    /// The search has more of the history to look at.
    searching: bool,
    /// Said with `Update::Below`.
    below: bool,
}

impl Worker {
    fn new(
        palette: Palette,
        fallback: Fallback,
        updates: mpsc::UnboundedSender<Update>,
        modes: Arc<AtomicU32>,
    ) -> Self {
        let raster = Raster::new(Fonts::new(FONT_PX, 1.0));
        let size = Size {
            columns: 80,
            rows: 24,
            cell: raster.cell(),
        };
        let mut core = Core::new(size, DEFAULT_SCROLLBACK, palette);
        core.set_focus(false);
        let now = Instant::now();
        let (fonts_tx, fonts_rx) = mpsc::unbounded_channel();
        Self {
            font_px: FONT_PX,
            last_size: None,
            fallback,
            fonts_tx,
            fonts_rx,
            asked: 0,
            incomplete: Vec::new(),
            searching: false,
            below: false,
            core,
            raster,
            view: View::default(),
            buffers: Vec::new(),
            updates,
            modes,
            output: None,
            reply: None,
            pending: Vec::new(),
            at: 0,
            visible: false,
            awaiting: false,
            force: false,
            next_frame: now,
            size: None,
            sized: false,
            told_output: false,
            sent: Sent::default(),
            line_at: now.checked_sub(LINE_EVERY).unwrap_or(now),
            line_due: None,
            focused: false,
            blink: true,
            cursor_on: true,
            blink_at: None,
            typed: now,
        }
    }

    /// Ends when the command channel closes.
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        loop {
            loop {
                match commands.try_recv() {
                    Ok(command) => self.command(command),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }
            self.timers(Instant::now());
            if self.frame_due().is_some_and(|due| due <= Instant::now()) {
                self.frame();
            }
            if self.at < self.pending.len() {
                self.piece();
                continue;
            }
            // About 1,000 lines at a time, so that commands are looked at between.
            if self.searching {
                self.searching = self.core.find_more();
                continue;
            }
            let wake = self.wake();
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
                Some(answer) = self.fonts_rx.recv(), if self.asked > 0 => self.supply(answer),
                block = async { self.output.as_mut()?.recv().await },
                    if self.output.is_some() => match block {
                        Some(block) => (self.pending, self.at) = (block, 0),
                        None => {
                            self.output = None;
                            let _ = self.updates.send(Update::Closed);
                        }
                    },
                _ = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now).into()),
                    if wake.is_some() => {}
            }
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Attach { output, reply } => {
                self.output = Some(output);
                self.reply = Some(reply);
            }
            Command::Print(bytes) => {
                self.core.print(&bytes);
                self.processed();
            }
            Command::Size {
                width,
                height,
                scale,
            } => {
                let size = (width, height, scale);
                if self.sized {
                    self.size = Some((size, Instant::now() + RESIZE_QUIET));
                } else {
                    self.resize(size);
                }
            }
            Command::Show(visible) => {
                self.visible = visible;
                self.view = View::default();
                self.awaiting = false;
                self.force = visible;
                self.told_output = false;
                if !visible {
                    self.buffers = Vec::new();
                    self.incomplete = Vec::new();
                }
            }
            Command::Shown => self.awaiting = false,
            Command::Focus(focused) => {
                // Focus events, for a program that asked for them.
                if self.focused != focused
                    && self.core.modes().contains(Modes::FOCUS)
                    && let Some(reply) = &self.reply
                {
                    reply(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
                }
                self.focused = focused;
                self.core.set_focus(focused);
                self.typed = Instant::now();
            }
            Command::Blink(blink) => self.blink = blink,
            Command::Scroll(scroll) => {
                self.core.scroll(scroll);
                self.follow_bottom();
            }
            Command::Scrollback(lines) => self.core.set_scrollback(lines),
            Command::Find { text, older } => {
                let step = if older { Step::Previous } else { Step::Next };
                self.core.find(&text, false, step);
                self.searching = !text.is_empty();
                self.force = true;
            }
            Command::FindEnd => {
                self.searching = false;
                self.core.find_end();
                self.force = true;
            }
            Command::LinkAt { at, reply } => reply(match at {
                Some(at) => self.core.link_at(at),
                None => self.core.last_link(),
            }),
            Command::Hover(at) => {
                let link = self.core.hover(at);
                let _ = self
                    .updates
                    .send(Update::Hover(link.map(|link| link.address)));
            }
            Command::Typed { escape } => {
                // Escape is the program's alone: selection and view stay.
                if !escape {
                    self.core.select(Select::Clear);
                    self.core.scroll(Scroll::Bottom);
                    self.follow_bottom();
                }
                self.typed = Instant::now();
                self.blink_at = None;
                if !self.cursor_on {
                    self.cursor_on = true;
                    self.core.set_cursor_on(true);
                }
            }
            Command::ResetColors => self.core.reset_colors(),
            Command::Text(reply) => reply(self.core.text()),
            Command::Font(px) => {
                self.font_px = px.clamp(FONT_MIN, FONT_MAX);
                match self.size.map(|(size, _)| size).or(self.last_size) {
                    Some(size) => {
                        self.size = None;
                        self.resize(size);
                    }
                    None => self.raster.fonts().resize(self.font_px, 1.0),
                }
            }
            Command::Select(select) => self.core.select(select),
            Command::Copy(reply) => reply(match self.core.selection_text() {
                Some(text) => Copied {
                    text,
                    selection: true,
                },
                None => Copied {
                    text: self.core.text(),
                    selection: false,
                },
            }),
            Command::Selection(reply) => reply(self.core.selection_text()),
            Command::ClearScrollback => self.core.clear_scrollback(),
            Command::Reset => {
                self.core.reset();
                self.processed();
            }
            #[cfg(test)]
            Command::Flush(done) => {
                if let Some((size, _)) = self.size.take() {
                    self.resize(size);
                }
                loop {
                    while self.at < self.pending.len() {
                        self.piece();
                    }
                    let Some(Ok(block)) = self.output.as_mut().map(mpsc::Receiver::try_recv) else {
                        break;
                    };
                    (self.pending, self.at) = (block, 0);
                }
                while self.searching {
                    self.searching = self.core.find_more();
                }
                if self.visible && (self.force || self.core.is_dirty()) {
                    self.frame();
                }
                // What the frame asked the font thread for is drawn too.
                let until = Instant::now() + Duration::from_secs(2);
                while self.asked > 0 && Instant::now() < until {
                    match self.fonts_rx.try_recv() {
                        Ok(answer) => self.supply(answer),
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
                if self.visible && self.force {
                    self.frame();
                }
                let _ = done.send(());
            }
        }
    }

    /// At most one piece, so that a key or a tab that closes waits for no more.
    fn piece(&mut self) {
        let end = self.pending.len().min(self.at + PIECE);
        self.core.feed(&self.pending[self.at..end]);
        self.at = end;
        self.processed();
        // Lines that left the screen are searched too.
        self.searching |= self.core.found().is_some();
        if !self.below && self.core.scrolled().0 > 0 {
            self.below = true;
            let _ = self.updates.send(Update::Below(true));
        }
        if !self.visible && !self.told_output {
            self.told_output = true;
            let _ = self.updates.send(Update::Output);
        }
    }

    /// What the core has to say after it changed.
    fn processed(&mut self) {
        self.modes
            .store(self.core.modes().bits(), Ordering::Release);
        let replies = self.core.take_replies();
        if !replies.is_empty()
            && let Some(reply) = &self.reply
        {
            reply(replies);
        }
        if let Some(title) = self.core.take_title() {
            let _ = self.updates.send(Update::Title(title));
        }
        if self.core.take_bell() {
            let _ = self.updates.send(Update::Bell);
        }
    }

    /// Back at the bottom, nothing new is below the view.
    fn follow_bottom(&mut self) {
        if self.below && self.core.scrolled().0 == 0 {
            self.below = false;
            let _ = self.updates.send(Update::Below(false));
        }
    }

    /// Answers of the font thread. The rows that waited are drawn again.
    fn supply(&mut self, answer: Answer) {
        self.asked = self.asked.saturating_sub(1);
        for (c, face) in answer {
            self.raster.fonts().supply(c, face);
        }
        if !self.incomplete.is_empty() {
            self.force = true;
        }
    }

    fn timers(&mut self, now: Instant) {
        if let Some((size, due)) = self.size
            && due <= now
        {
            self.size = None;
            self.resize(size);
        }
        if self.core.deadline().is_some_and(|due| due <= now) {
            self.core.tick();
            self.processed();
        }
        if self.line_due.is_some_and(|due| due <= now) {
            self.line_due = None;
            self.force = true;
        }
        let blinks = self.blink
            && self.visible
            && self.focused
            && now < self.typed + BLINK_STOPS
            && self.core.cursor_blinks();
        if !blinks {
            self.blink_at = None;
            if !self.cursor_on {
                self.cursor_on = true;
                self.core.set_cursor_on(true);
            }
        } else if self.blink_at.is_none() {
            self.blink_at = Some(now + BLINK);
        } else if self.blink_at.is_some_and(|due| due <= now) {
            self.cursor_on = !self.cursor_on;
            self.core.set_cursor_on(self.cursor_on);
            self.blink_at = Some(now + BLINK);
        }
    }

    fn frame_due(&self) -> Option<Instant> {
        (self.visible && !self.awaiting && (self.force || self.core.is_dirty()))
            .then_some(self.next_frame)
    }

    fn wake(&self) -> Option<Instant> {
        [
            self.frame_due(),
            self.core.deadline(),
            self.size.map(|(_, due)| due),
            self.blink_at,
            self.line_due,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn resize(&mut self, (width, height, scale): (u32, u32, f32)) {
        self.sized = true;
        self.last_size = Some((width, height, scale));
        let cell = self.raster.cell();
        self.raster.fonts().resize(self.font_px, scale);
        let new = self.raster.cell();
        let size = Size {
            columns: (width / new.0.max(1)).clamp(MIN_COLUMNS.into(), MAX_COLUMNS.into()) as u16,
            rows: (height / new.1.max(1)).clamp(MIN_ROWS.into(), MAX_ROWS.into()) as u16,
            cell: new,
        };
        if self.core.resize(size) {
            let (columns, rows) = self.core.size();
            let _ = self.updates.send(Update::Resized(columns, rows));
        }
        if cell != new {
            self.view = View::default();
            self.force = true;
        }
    }

    fn frame(&mut self) {
        // Also after a clear, a reset or a program's own screen, which leave
        // nothing below.
        self.follow_bottom();
        self.force = false;
        self.core.snapshot(&mut self.view);
        let Some(colors) = &self.view.colors else {
            return;
        };
        let cell = self.raster.cell();
        let count = self.view.rows.len();
        self.buffers
            .resize_with(count, || ([Buffer::new(0, 0), Buffer::new(0, 0)], false));
        let mut changed = std::mem::take(&mut self.incomplete);
        changed.retain(|row| usize::from(*row) < count);
        changed.extend_from_slice(&self.view.changed);
        changed.sort_unstable();
        changed.dedup();
        let mut rows = Vec::with_capacity(changed.len());
        let mut bytes = 0;
        for index in changed {
            let row = &self.view.rows[usize::from(index)];
            let (pair, turn) = &mut self.buffers[usize::from(index)];
            let buffer = &mut pair[usize::from(*turn)];
            *turn = !*turn;
            let width = row.slots.len() as u32 * cell.0;
            if (buffer.width(), buffer.height()) != (width, cell.1) {
                *buffer = Buffer::new(width, cell.1);
            }
            #[cfg(test)]
            let held = buffer.as_bytes().as_ptr();
            if !self.raster.row(row, colors, buffer.make_mut_bytes()) {
                self.incomplete.push(index);
            }
            #[cfg(test)]
            if held != buffer.as_bytes().as_ptr() {
                tests::COPIED.fetch_add(1, Ordering::Relaxed);
            }
            bytes += buffer.as_bytes().len();
            rows.push((index, buffer.clone()));
        }
        let missing = self.raster.fonts().missing();
        if !missing.is_empty() {
            if self.fallback.ask(missing.clone(), self.fonts_tx.clone()) {
                self.asked += 1;
            } else {
                for c in missing {
                    self.raster.fonts().supply(c, None);
                }
                self.force = true;
            }
        }
        let now = Instant::now();
        let mut line = self.core.cursor_line();
        if line != self.sent.line {
            if now.duration_since(self.line_at) >= LINE_EVERY {
                self.line_at = now;
                self.line_due = None;
            } else {
                self.line_due = Some(self.line_at + LINE_EVERY);
                line.clone_from(&self.sent.line);
            }
        }
        let sent = Sent {
            grid: (self.view.columns, count as u16),
            cell,
            cursor: self.core.cursor_position(),
            scroll: self.core.scrolled(),
            found: self.core.found().unwrap_or_default(),
            line,
        };
        if rows.is_empty() && sent == self.sent {
            return;
        }
        let frame = Frame {
            grid: sent.grid,
            cell,
            rows,
            cursor: sent.cursor,
            scroll: sent.scroll,
            found: sent.found,
            line: sent.line.clone(),
        };
        self.sent = sent;
        self.awaiting = true;
        self.next_frame = now + INTERVAL * if bytes > LARGE { 2 } else { 1 };
        let _ = self.updates.send(Update::Frame(frame));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::test_font::{build, shape};
    use super::*;
    use rs_termix_term::{Face, Finder};
    use std::sync::atomic::AtomicUsize;

    /// Row buffers that had to be copied because Slint still held them.
    pub(super) static COPIED: AtomicUsize = AtomicUsize::new(0);

    struct Test {
        terminal: Terminal,
        updates: mpsc::UnboundedReceiver<Update>,
        output: mpsc::Sender<Vec<u8>>,
        replies: std::sync::mpsc::Receiver<Vec<u8>>,
    }

    impl Test {
        fn new() -> Self {
            Self::with(Fallback::system())
        }

        fn with(fallback: Fallback) -> Self {
            let (terminal, updates) =
                Terminal::start_with(super::super::palette(), fallback).unwrap();
            let (output, receiver) = mpsc::channel(16);
            let (sender, replies) = std::sync::mpsc::channel();
            terminal.send(Command::Attach {
                output: receiver,
                reply: Box::new(move |bytes| {
                    let _ = sender.send(bytes);
                }),
            });
            terminal.send(Command::Size {
                width: 80 * 8,
                height: 24 * 17,
                scale: 1.0,
            });
            terminal.send(Command::Show(true));
            Self {
                terminal,
                updates,
                output,
                replies,
            }
        }

        async fn frame(&mut self) -> Frame {
            let wait = Duration::from_secs(5);
            loop {
                let update = tokio::time::timeout(wait, self.updates.recv()).await;
                if let Some(Update::Frame(frame)) = update.expect("a frame") {
                    return frame;
                }
            }
        }

        async fn feed(&self, bytes: &[u8]) {
            self.output.send(bytes.to_vec()).await.unwrap();
        }

        fn flush(&self) {
            let (done, flushed) = std::sync::mpsc::channel();
            self.terminal.send(Command::Flush(done));
            flushed.recv_timeout(Duration::from_secs(5)).unwrap();
        }

        fn text(&self) -> String {
            let (send, text) = std::sync::mpsc::channel();
            self.terminal.send(Command::Text(Box::new(move |t| {
                let _ = send.send(t);
            })));
            text.recv_timeout(Duration::from_secs(5)).unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn only_changed_rows_are_sent_and_one_frame_waits_to_be_taken() {
        let mut test = Test::new();
        // What the UI would hold, as Slint does.
        let mut held: Vec<Option<Buffer>> = vec![None; 24];
        let mut take = |frame: Frame| -> Vec<u16> {
            let changed = frame.rows.iter().map(|(row, _)| *row).collect();
            for (row, buffer) in frame.rows {
                held[usize::from(row)] = Some(buffer);
            }
            changed
        };
        let first = test.frame().await;
        assert_eq!((first.grid, first.cell), ((80, 24), (8, 17)));
        assert_eq!(take(first).len(), 24);
        test.terminal.send(Command::Shown);

        let copied = COPIED.load(Ordering::Relaxed);
        for _ in 0..100 {
            test.feed(b"x").await;
            assert_eq!(take(test.frame().await), [0]);
            test.terminal.send(Command::Shown);
            test.feed(b"\x1b[Dy").await;
            assert_eq!(take(test.frame().await), [0]);
            test.terminal.send(Command::Shown);
            test.feed(b"\x1b[D").await;
            take(test.frame().await);
            test.terminal.send(Command::Shown);
        }
        assert_eq!(COPIED.load(Ordering::Relaxed), copied);

        // The same content again draws nothing.
        test.feed(b"\x1b[Hsame").await;
        test.frame().await;
        test.terminal.send(Command::Shown);
        test.feed(b"\x1b[Hsame").await;
        test.flush();
        assert!(test.updates.try_recv().is_err());

        // No second frame before the first one was taken.
        test.feed(b"\r\none").await;
        test.frame().await;
        test.feed(b"\r\ntwo").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(test.updates.try_recv().is_err());
        test.terminal.send(Command::Shown);
        test.frame().await;

        // A hidden terminal makes no frame and says once that there is output.
        test.terminal.send(Command::Show(false));
        test.feed(b"\r\nthree").await;
        test.feed(b"\r\nfour").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(matches!(test.updates.try_recv(), Ok(Update::Output)));
        assert!(test.updates.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn answers_queries_ends_an_update_without_an_end_and_reports_the_close() {
        let mut test = Test::new();
        test.feed(b"ab\x1b[6n").await;
        test.flush();
        assert_eq!(test.replies.try_recv().unwrap(), b"\x1b[1;3R");
        test.feed(b"\x1b[?2026hheld\x1b[6n").await;
        test.flush();
        assert_eq!(test.text(), "ab");
        // Released by its own timer.
        let replies = test.replies.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(replies, b"\x1b[1;7R");
        assert_eq!(test.text(), "abheld");
        test.feed(b"\x1b[?2004h").await;
        test.flush();
        assert!(test.terminal.modes().contains(Modes::BRACKETED_PASTE));
        drop(std::mem::replace(&mut test.output, mpsc::channel(1).0));
        loop {
            match tokio::time::timeout(Duration::from_secs(5), test.updates.recv()).await {
                Ok(Some(Update::Closed)) => break,
                Ok(Some(_)) => {}
                _ => panic!("the end of the output was not reported"),
            }
        }
    }

    /// A character that the bundled face lacks is drawn once the injected font
    /// thread answers, without any other change on the screen. The machine's
    /// fonts are never asked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn an_injected_font_draws_what_the_bundled_one_lacks() {
        const HAN: char = '\u{4e00}';
        let face = Face::new(build(&[shape(HAN, 1000, [0, 0, 1000, 800])]), 0).unwrap();
        let fallback = Fallback::spawn(move || Finder::only(vec![face]));
        let mut test = Test::with(fallback);
        test.frame().await;
        test.terminal.send(Command::Shown);
        test.feed(format!("\x1b[?25l{HAN}").as_bytes()).await;
        let foreground = super::super::palette().foreground;
        let drawn = |frame: &Frame| {
            frame.rows.iter().any(|(row, buffer)| {
                *row == 0
                    && buffer
                        .as_slice()
                        .iter()
                        .any(|p| (p.r, p.g, p.b) == (foreground.r, foreground.g, foreground.b))
            })
        };
        loop {
            let frame = test.frame().await;
            test.terminal.send(Command::Shown);
            if drawn(&frame) {
                break;
            }
        }
    }

    /// A larger text makes fewer cells, and the server is told.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn the_text_size_changes_the_grid() {
        let mut test = Test::new();
        let first = test.frame().await;
        assert_eq!((first.grid, first.cell), ((80, 24), (8, 17)));
        test.terminal.send(Command::Shown);
        test.terminal.send(Command::Font(20.0));
        let frame = test.frame().await;
        assert_eq!(frame.cell, (12, 26));
        assert_eq!(frame.grid, (53, 15));
        test.terminal.send(Command::Shown);
        // Beyond the limits it stays at them.
        test.terminal.send(Command::Font(99.0));
        assert!(test.frame().await.cell.1 <= 32);
    }

    /// Focus events only for a program that asked, the title, the bell and the
    /// matches of a search.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn focus_events_title_bell_and_search() {
        let mut test = Test::new();
        test.terminal.send(Command::Focus(true));
        test.terminal.send(Command::Focus(false));
        test.feed(b"needle\r\n\x1b[?1004h").await;
        test.flush();
        assert!(test.replies.try_recv().is_err());
        test.terminal.send(Command::Focus(true));
        test.terminal.send(Command::Focus(true));
        test.terminal.send(Command::Focus(false));
        test.flush();
        assert_eq!(test.replies.try_recv().unwrap(), b"\x1b[I");
        assert_eq!(test.replies.try_recv().unwrap(), b"\x1b[O");
        assert!(test.replies.try_recv().is_err());

        // The frames are dropped as they come, as the UI gives the rows back.
        let (mut title, mut bell, mut found) = (None, false, (0, 0));
        let mut take = |test: &mut Test| {
            while let Ok(update) = test.updates.try_recv() {
                match update {
                    Update::Title(t) => title = t,
                    Update::Bell => bell = true,
                    Update::Frame(frame) => {
                        found = frame.found;
                        test.terminal.send(Command::Shown);
                    }
                    _ => {}
                }
            }
        };
        take(&mut test);
        test.feed(b"\x1b]2;logs\x07\x07").await;
        test.feed(&b"hay\r\n".repeat(3000)).await;
        test.feed(b"needle").await;
        test.flush();
        take(&mut test);
        test.terminal.send(Command::Find {
            text: "needle".into(),
            older: true,
        });
        test.flush();
        take(&mut test);
        assert_eq!((title.as_deref(), bell), (Some("logs"), true));
        // Both were found, across the history; the newer one is current.
        assert_eq!(found, (2, 2));
    }

    /// Escape leaves the view and the selection alone, and "New output" goes
    /// when there is nothing below any more, however that came about.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn escape_keeps_the_view_and_new_output_ends_with_the_history() {
        let mut test = Test::new();
        // Each flush is followed by taking its frames, as the UI gives the rows
        // back; a held row would be copied, which another test counts.
        let take = |test: &mut Test| {
            test.flush();
            let (mut below, mut offset) = (None, None);
            while let Ok(update) = test.updates.try_recv() {
                match update {
                    Update::Below(b) => below = Some(b),
                    Update::Frame(frame) => {
                        offset = Some(frame.scroll.0);
                        test.terminal.send(Command::Shown);
                    }
                    _ => {}
                }
            }
            (below, offset)
        };
        test.feed(&b"line\r\n".repeat(100)).await;
        take(&mut test);
        test.terminal.send(Command::Scroll(Scroll::Lines(10)));
        take(&mut test);
        test.feed(b"more\r\n").await;
        assert_eq!(take(&mut test).0, Some(true));
        test.terminal.send(Command::Select(Select::All));
        take(&mut test);
        let selected = || {
            let (send, text) = std::sync::mpsc::channel();
            test.terminal.send(Command::Selection(Box::new(move |t| {
                let _ = send.send(t);
            })));
            text.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        let before = selected();
        assert!(before.is_some());
        test.terminal.send(Command::Typed { escape: true });
        assert_eq!(selected(), before);
        let (below, offset) = take(&mut test);
        assert_eq!(below, None);
        assert!(offset.is_none_or(|offset| offset > 0), "{offset:?}");
        test.terminal.send(Command::ClearScrollback);
        assert_eq!(take(&mut test), (Some(false), Some(0)));
    }

    /// "Ending" of 9.1: the runtime goes at a random moment of a flood.
    #[test]
    fn ending() {
        static PANICS: AtomicUsize = AtomicUsize::new(0);
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() == Some("terminal") {
                PANICS.fetch_add(1, Ordering::SeqCst);
            }
            hook(info);
        }));
        let flood = b"a line of output that scrolls the screen\r\n".repeat(1500);
        for round in 0..200_u64 {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let guard = runtime.enter();
            let Test {
                terminal,
                mut updates,
                output,
                ..
            } = Test::new();
            let block = flood.clone();
            runtime.spawn(async move { while output.send(block.clone()).await.is_ok() {} });
            // Weak, so that dropping the terminal still closes the channel.
            let commands = terminal.commands.as_ref().unwrap().downgrade();
            runtime.spawn(async move {
                while updates.recv().await.is_some() {
                    if let Some(commands) = commands.upgrade() {
                        let _ = commands.send(Command::Shown);
                    }
                }
            });
            // The worker's clone lives as long as its thread.
            let alive = terminal.modes.clone();
            std::thread::sleep(Duration::from_micros(round * 7919 % 4000));
            drop(terminal);
            join_workers();
            assert_eq!(Arc::strong_count(&alive), 1, "round {round}: still running");
            drop(guard);
            drop(runtime);
        }
        assert_eq!(PANICS.load(Ordering::SeqCst), 0);
    }
}
