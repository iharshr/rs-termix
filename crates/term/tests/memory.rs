//! Memory with hostile output, measured from outside. One test, because the
//! figures are those of the whole process.
#![cfg(target_os = "linux")]
mod common;
use common::*;
use rs_termix_term::Core;

fn resident() -> usize {
    figure("VmRSS")
}

fn figure(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(name)).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<usize>()
        .unwrap()
        * 1024
}

#[test]
fn hostile_output_does_not_fill_memory() {
    const MIB: usize = 1 << 20;
    let endless = |start: &str, fill: &str| {
        let mut bytes = start.as_bytes().to_vec();
        while bytes.len() < 12 * MIB {
            bytes.extend_from_slice(fill.as_bytes());
        }
        bytes
    };
    for (name, bytes, limit) in [
        ("OSC", endless("\x1b]0;", "aaaaaaaaaaaaaaaa"), MIB),
        (
            "OSC after NUL",
            endless("\x1b\0]52;c;", "aaaaaaaaaaaaaaaa"),
            MIB,
        ),
        ("DCS", endless("\x1bPq", "aaaaaaaaaaaaaaaa"), MIB),
        ("APC", endless("\x1b_G", "aaaaaaaaaaaaaaaa"), MIB),
        ("PM", endless("\x1b^", "aaaaaaaaaaaaaaaa"), MIB),
        ("SOS", endless("\x1bX", "aaaaaaaaaaaaaaaa"), MIB),
        ("CSI", endless("\x1b[", "1234;5678:9;"), MIB),
        ("combining", endless("a", "\u{301}\u{302}\u{303}"), MIB),
        (
            "combining and back",
            endless("a", "b\x1b[D\u{301}\u{302}"),
            MIB,
        ),
        ("soft hyphens", endless("a", "\u{ad}\u{ad}\u{ad}"), MIB),
        (
            "titles",
            endless("", "\x1b]2;0123456789012345678901234567890\x07\x1b[22t"),
            MIB,
        ),
        // The parser holds up to 2 MiB back.
        ("synchronized", endless("\x1b[?2026h", "aaaa\r"), 4 * MIB),
    ] {
        let mut core: Core = core(80, 24);
        // What a terminal needs in any case.
        core.feed(b"warm up\x1b]0;x\x07\x1b[2J\x1b[H");
        let before = resident();
        core.feed(&bytes);
        let grown = resident().saturating_sub(before);
        assert!(grown < limit, "{name}: {} KiB", grown / 1024);
        // Still usable.
        core.feed(b"\x18\x1bcafter");
        assert_eq!(core.text(), "after", "{name}");
    }

    // Links that scrolled into the history before the terminal was reset.
    let mut core = core(200, 24);
    let before = resident();
    for round in 0..15 {
        let mut links = String::new();
        for n in 0..5_600 {
            let address = "x".repeat(2_040);
            links += &format!("\x1b]8;;http://a.example/{round}/{n}/{address}\x07l");
        }
        core.feed(links.as_bytes());
        core.feed("\n".repeat(24).as_bytes());
        core.feed(b"\x1bc");
    }
    let grown = resident().saturating_sub(before);
    assert!(grown < 60 * MIB, "links: {} MiB", grown / MIB);
    drop(core);

    // Wider rows need a shorter history, also for the moment of the change: 20,000
    // rows of 1,000 cells would be 480 MB.
    let mut core = Core::new(size(100, 24), 20_000, palette());
    core.feed("x\r\n".repeat(20_000).as_bytes());
    let before = figure("VmHWM");
    core.resize(size(1_000, 24));
    let grown = figure("VmHWM") - before;
    assert!(grown < 150 * MIB, "{} MiB", grown / MIB);
}
