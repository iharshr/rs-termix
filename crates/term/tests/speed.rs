//! Time at 200 × 60 cells. Run it alone, with a release build:
//! `cargo test --release -p rs-termix-term --test speed -- --ignored --nocapture`
//!
//! `TERM_SPEED_FACTOR=2` allows twice the time, for shared machines.
mod common;
#[path = "common/draw.rs"]
mod draw;
use common::*;
use rs_termix_term::*;
use std::{
    sync::{Mutex, MutexGuard, mpsc},
    time::{Duration, Instant},
};

/// One at a time, or they measure each other.
fn alone() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn factor() -> f64 {
    let factor = std::env::var("TERM_SPEED_FACTOR").ok();
    factor.map_or(1.0, |factor| factor.parse().unwrap())
}

fn at_least(name: &str, speed: f64, limit: f64) {
    println!("{name}: {speed:.0} MiB/s (limit {limit})");
    assert!(speed >= limit / factor(), "{name}: {speed:.0} MiB/s");
}

fn at_most(name: &str, mut times: Vec<Duration>, percent: usize, limit: f64) {
    times.sort();
    let time = times[(times.len() * percent / 100).min(times.len() - 1)].as_secs_f64() * 1e3;
    println!("{name}: {time:.2} ms (limit {limit})");
    assert!(time <= limit * factor(), "{name}: {time:.2} ms");
}

fn flood() -> String {
    (0..200_000)
        .map(|i| {
            format!(
                "2026-12-25 INFO service[{}] request id={i} status=200\r\n",
                i % 977
            )
        })
        .collect()
}

fn mix() -> String {
    (0..30_000)
        .map(|i| {
            format!(
                "\x1b[38;5;{}merror \x1b[48;2;{};80;40mfox 界面 e\u{301}\x1b[0m 😀 \x1b[{}G\x1b[1;4mx\x1b[0m{}",
                i % 256,
                i % 200,
                i % 180,
                if i % 5 == 0 { "\r\n" } else { "" }
            )
        })
        .collect()
}

/// Real programs: the streams of the golden tests, again and again.
fn recording() -> String {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let once: String = ["vim.vt", "less.vt", "tmux.vt"]
        .iter()
        .map(|name| std::fs::read_to_string(data.join(name)).unwrap())
        .collect();
    once.repeat((8 << 20) / once.len())
}

fn speed(bytes: usize, start: Instant) -> f64 {
    bytes as f64 / start.elapsed().as_secs_f64() / f64::from(1 << 20)
}

#[test]
#[ignore = "measures time, needs a release build"]
fn parses_fast_enough() {
    let _alone = alone();
    for (name, stream) in [
        ("flood", flood()),
        ("mix", mix()),
        ("recording", recording()),
    ] {
        let mut core = core(200, 60);
        core.feed(stream.as_bytes());
        let start = Instant::now();
        for _ in 0..5 {
            core.feed(stream.as_bytes());
        }
        at_least(name, speed(5 * stream.len(), start), 30.0);
    }
}

/// What the worker of a terminal does for each frame.
struct Worker {
    core: Core,
    view: View,
    raster: Raster,
    buffers: Vec<[Vec<u8>; 2]>,
    frames: usize,
}

impl Worker {
    fn new(scale: f32) -> Self {
        let raster = draw::raster(scale);
        let (width, height) = raster.cell();
        let bytes = 200 * (width * height * 3) as usize;
        Self {
            core: core(200, 60),
            view: View::default(),
            raster,
            buffers: vec![[vec![0; bytes], vec![0; bytes]]; 60],
            frames: 0,
        }
    }

    /// Draws the changed rows and gives their number.
    fn frame(&mut self) -> usize {
        self.core.snapshot(&mut self.view);
        self.frames += 1;
        let colors = self.view.colors.as_ref().unwrap();
        for &row in &self.view.changed {
            let row = usize::from(row);
            let out = &mut self.buffers[row][self.frames % 2];
            self.raster.row(&self.view.rows[row], colors, out);
        }
        for c in self.raster.fonts().missing() {
            self.raster.fonts().supply(c, None);
        }
        self.view.changed.len()
    }
}

/// A screen full of text in many colours, different for each `n`.
fn full_screen(n: usize) -> String {
    let mut out = String::from("\x1b[H");
    for row in 0..60 {
        for word in 0..25 {
            let color = (n + row * 7 + word * 3) % 256;
            out += &format!("\x1b[{};38;5;{color}m{:07} ", word % 5, n * 31 + row * word);
        }
        if row < 59 {
            out += "\r\n";
        }
    }
    out
}

#[test]
#[ignore = "measures time, needs a release build"]
fn draws_fast_enough() {
    let _alone = alone();
    for (scale, limit) in [(1.0, 4.0), (2.0, 10.0)] {
        let mut worker = Worker::new(scale);
        let mut all = Vec::new();
        for n in 0..220 {
            worker.core.feed(full_screen(n).as_bytes());
            let start = Instant::now();
            assert_eq!(worker.frame(), 60);
            all.push(start.elapsed());
        }
        // The first ones fill the glyph cache.
        let all = all.split_off(20);
        at_most(&format!("all rows, scale {scale}"), all, 50, limit);

        let mut one = Vec::new();
        for n in 0..1_000 {
            let letter = (b'a' + (n % 26) as u8) as char;
            worker.core.feed(format!("\x1b[30;100H{letter}").as_bytes());
            let start = Instant::now();
            assert!((1..=2).contains(&worker.frame()));
            one.push(start.elapsed());
        }
        // The limit is for the worker and the window together.
        at_most(&format!("one row, scale {scale}"), one, 50, 1.0);
    }
}

#[test]
#[ignore = "measures time, needs a release build"]
fn parses_fast_enough_while_drawing() {
    let _alone = alone();
    let interval = Duration::from_secs_f64(1.0 / 60.0);
    for (name, stream) in [
        ("flood", flood()),
        ("mix", mix()),
        ("recording", recording()),
    ] {
        let mut worker = Worker::new(1.0);
        let (start, mut last) = (Instant::now(), Instant::now());
        for _ in 0..8 {
            for piece in stream.as_bytes().chunks(PIECE) {
                worker.core.feed(piece);
                if last.elapsed() >= interval {
                    last = Instant::now();
                    worker.frame();
                }
            }
        }
        assert!(worker.frames > 10, "{} frames", worker.frames);
        let name = format!("{name} while drawing");
        at_least(&name, speed(8 * stream.len(), start), 30.0);
    }
}

#[test]
#[ignore = "measures time, needs a release build"]
fn echo_is_fast_during_a_flood() {
    let _alone = alone();
    // Without the window: from offering bytes to a full channel of 16 blocks until
    // the frame that shows them is drawn.
    let (sender, receiver) = mpsc::sync_channel::<(Instant, Vec<u8>)>(16);
    let writer = std::thread::spawn(move || {
        let stream = flood();
        for _ in 0..20 {
            for block in stream.as_bytes().chunks(PIECE) {
                if sender.send((Instant::now(), block.to_vec())).is_err() {
                    return;
                }
            }
        }
    });
    let interval = Duration::from_secs_f64(1.0 / 60.0);
    let mut worker = Worker::new(1.0);
    let (mut last, mut waiting, mut times) = (Instant::now(), Vec::new(), Vec::new());
    for (offered, block) in receiver {
        worker.core.feed(&block);
        waiting.push(offered);
        if last.elapsed() >= interval {
            last = Instant::now();
            worker.frame();
            times.extend(waiting.drain(..).map(|offered| offered.elapsed()));
        }
    }
    writer.join().unwrap();
    assert!(times.len() > 1_000);
    at_most("echo during a flood, 95th percentile", times, 95, 35.0);
}

/// Counting marks, colours and links again walks over the whole history. It must not
/// keep the thread busy, also with content that is made for that.
#[test]
#[ignore = "measures time, needs a release build"]
fn heavy_cells_do_not_block() {
    let _alone = alone();
    let colors = |n: usize| {
        format!(
            "\x1b[4;58;2;{};{};{}mu",
            n >> 16 & 255,
            n >> 8 & 255,
            n & 255
        )
    };
    let marks = |n: usize| {
        let mark = |shift: usize| char::from_u32(0x300 + (n >> shift & 63) as u32).unwrap();
        format!("a{}{}{}", mark(0), mark(6), mark(12))
    };
    let links = |n: usize| format!("\x1b]8;;http://a.b/{n}\x07l");
    // Cells that take turns with two links, which are looked at for each cell.
    let turns = |_: usize| "\x1b[58;5;1mx\x1b[58;5;2mx\x1b[58;5;3mx".to_owned();
    let clear = |n: usize| format!("{}\n\x1b[3J", colors(n));
    let reset = |n: usize| format!("{}\n\x1bc", colors(n));
    let swap = |n: usize| format!("{}\x1b[?47h{}\x1b[?47l", colors(n), colors(n + 1));
    let contents: [(&str, &dyn Fn(usize) -> String); 7] = [
        ("colours", &colors),
        ("marks", &marks),
        ("links", &links),
        ("turns", &turns),
        ("clearing", &clear),
        ("reset", &reset),
        ("screens", &swap),
    ];
    for (columns, rows) in [(200, 60), (1_000, 500)] {
        for (name, content) in contents {
            let mut core = core(columns, rows);
            // One link through everything, so that the cells cannot share blocks.
            core.feed(b"\x1b]8;;http://a.example/\x07");
            let (mut slowest, mut n, mut fed) = (Duration::ZERO, 0, 0);
            let start = Instant::now();
            // Enough for a full history of each content.
            while fed < 48 << 20 && start.elapsed() < Duration::from_secs(8) {
                let mut piece = String::new();
                while piece.len() < PIECE - 100 {
                    piece += &content(n);
                    n += 1;
                }
                let start = Instant::now();
                core.feed(piece.as_bytes());
                slowest = slowest.max(start.elapsed());
                fed += piece.len();
            }
            let name = format!("slowest piece, {name}, {columns} x {rows}");
            at_most(&name, vec![slowest], 100, 250.0);
        }
    }
    let mut core = core(200, 60);
    core.feed(marks(1).repeat(2_100_000).as_bytes());
    for columns in [240, 200] {
        let start = Instant::now();
        core.resize(size(columns, 60));
        let name = format!("new width {columns} with a full wrapped history");
        at_most(&name, vec![start.elapsed()], 100, 500.0);
    }
}
