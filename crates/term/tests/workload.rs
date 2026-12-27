//! Peak memory of a long session with mixed output. A file of its own, because the
//! figure is that of the whole process. `cargo test --release -p rs-termix-term
//! --test workload -- --ignored --nocapture`
#![cfg(target_os = "linux")]
mod common;
use common::*;
use rs_termix_term::*;

const MIB: usize = 1 << 20;

/// In KiB, as the system counts it.
fn figure(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(name)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// 32 KiB of a log, coloured words, a scroll region that moves and a screen that
/// is drawn again, in turn.
fn piece(n: usize) -> Vec<u8> {
    let mut out = String::new();
    let mut i = 0;
    while out.len() < PIECE {
        i += 1;
        out += &match n % 4 {
            0 => format!("2026-12-25 INFO service[{n}] request id={i} status=200 {n:0120}\r\n"),
            1 => format!(
                "\x1b[1;38;5;{}merror\x1b[0m \x1b[48;2;{};80;40m{i:0150}\x1b[0m\r\n",
                i % 256,
                n % 200
            ),
            2 => format!("\x1b[5;40r\x1b[40;1H\n{i:0100}\x1b[3S\x1b[2T\x1b[r\x1b[60;1H\r\n"),
            _ => format!("\x1b[{};1H\x1b[K\x1b[7m{i:0180}\x1b[0m", i % 60 + 1),
        };
    }
    out.truncate(PIECE);
    out.into_bytes()
}

#[test]
#[ignore = "measures the memory of the whole process"]
fn a_long_session_stays_within_its_memory() {
    let before = figure("VmRSS");
    let mut core = core(200, 60);
    let mut view = View::default();
    let mut fed = 0;
    let mut feed = |core: &mut Core, bytes: &[u8]| {
        core.feed(bytes);
        core.snapshot(&mut view);
        core.take_replies();
        fed += bytes.len();
    };
    // Generated piece by piece, so that the input itself is not counted.
    for n in 0..20 * MIB / PIECE {
        feed(&mut core, &piece(n));
    }
    let used = figure("VmHWM") - before;
    feed(&mut core, b"\x18\x1b]0;");
    for _ in 0..10 * MIB / PIECE {
        feed(&mut core, &[b'a'; PIECE]);
    }
    let string = figure("VmHWM") - before - used;
    // Without an end of the string: CAN drops it.
    feed(&mut core, b"\x18");
    for n in 0..20 * MIB / PIECE {
        feed(&mut core, &piece(n));
    }
    let peak = figure("VmHWM") - before;
    println!(
        "{} MiB of output, {} lines of history: peak {} MiB (limit 60), \
         of these {string} KiB for the unterminated OSC string (limit 1024)",
        fed / MIB,
        core.scrolled().1,
        peak / 1024
    );
    assert_eq!(core.scrolled().1, 10_000);
    assert!(string <= 1024, "{string} KiB");
    assert!(peak <= 60 * 1024, "{peak} KiB");
}
