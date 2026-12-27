//! The limits of 9.3 that need the pipeline or the UI. Release build only:
//! `cargo test --release -p rs-termix term_speed -- --ignored --nocapture`
use super::{Command, Terminal, Update, palette};
use rs_termix_term::{Core, Size};
use slint::{
    ComponentHandle, Model, PhysicalSize, VecModel,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{fmt::Write, rc::Rc, time::Instant};
use tokio::sync::mpsc;

slint::slint! {
    #[edition = "1.19"]
    export component Rows inherits Window {
        in property <[image]> lines;
        in property <int> cell;
        for line[row] in root.lines: Image {
            x:0px; y:row * root.cell * 1phx;
            width:self.source.width * 1phx; height:root.cell * 1phx;
            source:line; image-fit:fill;
        }
    }
}

struct Headless(Rc<MinimalSoftwareWindow>);
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn streams() -> [(&'static str, Vec<u8>); 3] {
    let flood =
        b"2026-12-26 12:00:00 INFO request handled in 12 ms path=/api/hosts\r\n".repeat(200_000);
    let mut mix = String::new();
    let mut screen = String::new();
    for i in 0..60_000 {
        let _ = write!(
            mix,
            "\x1b[38;5;{}mcolour \x1b[38;2;10;{};200mtrue \x1b[1;4mbold\x1b[0m \u{754c}\u{754c} e\u{301} \x1b[{}G*\r\n",
            i % 256,
            i % 256,
            i % 150 + 1
        );
        let _ = write!(
            screen,
            "\x1b[{};{}H\x1b[3{}mfn main() {{ let value = {i}; }}\x1b[K\x1b[0m",
            i % 60 + 1,
            i % 40 + 1,
            i % 8
        );
    }
    [
        ("flood", flood),
        ("mix", mix.into_bytes()),
        ("repaint", screen.into_bytes()),
    ]
}

/// A full repaint whose every row differs from the one before.
fn repaint(round: usize) -> Vec<u8> {
    let mut out = String::from("\x1b[H");
    for row in 0..60 {
        let letter = char::from(b'a' + ((row + round) % 26) as u8);
        let _ = write!(out, "\x1b[{}H", row + 1);
        out.extend(std::iter::repeat_n(letter, 200));
    }
    out.into_bytes()
}

#[test]
#[ignore = "timing, release build"]
fn term_speed() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    for (name, stream) in streams() {
        let size = Size {
            columns: 200,
            rows: 60,
            cell: (8, 17),
        };
        let mut core = Core::new(size, 10_000, palette());
        let start = Instant::now();
        core.feed(&stream);
        let rate = stream.len() as f64 / start.elapsed().as_secs_f64() / 1048576.0;
        println!("parse {name}: {rate:.0} MiB/s");
    }

    let ui = Rows::new().unwrap();
    ui.show().unwrap();
    for (scale, cell, width, height) in
        [(1.0_f32, (8, 17), 1600, 1020), (2.0, (16, 34), 3200, 2040)]
    {
        window.set_size(PhysicalSize::new(width, height));
        let lines = Rc::new(VecModel::from(vec![slint::Image::default(); 60]));
        ui.set_cell(cell.1);
        ui.set_lines(lines.clone().into());
        let mut pixels = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
        let mut draw = || {
            slint::platform::update_timers_and_animations();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });
        };
        draw();
        let (terminal, mut updates) = Terminal::start(palette()).unwrap();
        let (output, receiver) = mpsc::channel(16);
        let (answer, answered) = std::sync::mpsc::channel();
        terminal.send(Command::Attach {
            output: receiver,
            reply: Box::new(move |_| {
                let _ = answer.send(());
            }),
        });
        terminal.send(Command::Size {
            width,
            height,
            scale,
        });
        terminal.send(Command::Show(true));
        // Shows a frame as `show_frame` does, and returns the UI's time.
        let mut show = |frame: super::Frame| {
            let start = Instant::now();
            for (row, buffer) in frame.rows {
                lines.set_row_data(row.into(), slint::Image::from_rgb8(buffer));
            }
            draw();
            terminal.send(Command::Shown);
            start.elapsed().as_secs_f64() * 1000.0
        };
        // `None`: nothing was left to draw.
        let mut next = || {
            let start = Instant::now();
            while start.elapsed().as_millis() < 500 {
                match updates.try_recv() {
                    Ok(Update::Frame(frame)) => return Some(frame),
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(std::time::Duration::from_micros(100)),
                }
            }
            None
        };
        show(next().unwrap());
        // Time from offering the bytes until the frame is ready for the UI,
        // without the wait for the next refresh.
        let mut measure = |bytes: Vec<u8>, rows: usize| {
            std::thread::sleep(std::time::Duration::from_millis(40));
            let start = Instant::now();
            output.blocking_send(bytes).unwrap();
            // A late cursor line comes as a frame without rows.
            let frame = loop {
                let frame = next().unwrap();
                if !frame.rows.is_empty() {
                    break frame;
                }
                show(frame);
            };
            let worker = start.elapsed().as_secs_f64() * 1000.0;
            assert!(frame.rows.len() >= rows, "{}", frame.rows.len());
            (worker, show(frame))
        };
        let (mut one, mut all, mut ui_all) = (vec![], vec![], vec![]);
        for round in 0..30 {
            measure(repaint(round), 1);
            let (worker, painted) = measure(repaint(round + 1), 60);
            all.push(worker);
            ui_all.push(painted);
            let (worker, painted) = measure(b"\x1b[30;100Hx\x1b[30;100H \x1b[30;100H#".to_vec(), 1);
            one.push(worker + painted);
        }
        println!(
            "scale {scale}: one row, worker and UI {:.2} ms; all rows, worker {:.2} ms, UI {:.2} ms",
            median(one),
            median(all),
            median(ui_all)
        );

        // A flood: parsing goes on while frames are drawn and shown.
        let flood = streams()[0].1.repeat(8);
        let total = flood.len();
        let start = Instant::now();
        let feeder = output.clone();
        let fed = std::thread::spawn(move || {
            for block in flood.chunks(32 * 1024) {
                feeder.blocking_send(block.to_vec()).unwrap();
            }
            start.elapsed().as_secs_f64()
        });
        // Echo: from offering a block to the full channel until a frame that was
        // made after it was processed. Its answer to a query says when that was.
        let mut echoes = vec![];
        while !fed.is_finished() {
            let offered = Instant::now();
            output.blocking_send(b"\x1b[6n".to_vec()).unwrap();
            while answered.try_recv().is_err() {
                if let Some(frame) = next() {
                    show(frame);
                }
            }
            if let Some(frame) = next() {
                show(frame);
            }
            echoes.push(offered.elapsed().as_secs_f64() * 1000.0);
        }
        let rate = total as f64 / fed.join().unwrap() / 1048576.0;
        echoes.sort_by(f64::total_cmp);
        let p95 = echoes[echoes.len() * 95 / 100];
        println!(
            "scale {scale}: parse while drawing {rate:.0} MiB/s; echo p95 {p95:.1} ms of {}",
            echoes.len()
        );
        drop(terminal);
        super::join_workers();
    }
}
