//! Memory of a full history. A file of its own, because the figure is that of the
//! whole process. `cargo test --release -p rs-termix-term --test history -- --ignored
//! --nocapture`
#![cfg(target_os = "linux")]
mod common;
use common::*;

#[test]
#[ignore = "measures the memory of the whole process"]
fn a_full_history_fits_its_limit() {
    let resident = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS"));
        let figure = line.unwrap().split_whitespace().nth(1).unwrap();
        figure.parse::<usize>().unwrap() / 1024
    };
    let before = resident();
    let mut core = core(200, 60);
    let line = "x".repeat(200) + "\r\n";
    for _ in 0..11_000 {
        core.feed(line.as_bytes());
    }
    assert_eq!(core.scrolled().1, 10_000);
    let used = resident().saturating_sub(before);
    println!("history of 10,000 × 200: {used} MiB (limit 60)");
    assert!(used <= 60, "{used} MiB");
}
