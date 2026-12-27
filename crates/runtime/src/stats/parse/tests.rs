use super::*;
use crate::stats::COLLECT;
use std::time::Duration;

const LINUX: &[(&str, &str)] = &[
    (
        "cpu",
        "cpu  100 0 100 800 0 0 0 0 0 0\ncpu  150 0 150 900 0 0 0 0 0 0\n",
    ),
    (
        "mem",
        "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 600 kB\nBuffers: 10 kB\nCached: 90 kB\nSwapTotal: 500 kB\nSwapFree: 200 kB\n",
    ),
    ("load", "0.50 1.25 2.00 1/99 123\n"),
    ("uptime", "12345.67 999.00\n"),
    ("cores", "4\n"),
    ("os", "PRETTY_NAME=\"Test Linux 1\"\n"),
    (
        "net",
        "    lo: 9 9 0 0 0 0 0 0 9 9 0 0 0 0 0 0\n  eth0:1000 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0\n",
    ),
    ("disk", "/dev/test disk 1000 400 500 45% /\n"),
];

fn output(sections: &[(&str, &str)]) -> Vec<u8> {
    let mut out = "rs-termix-stats 1\n".to_string();
    for (name, body) in sections {
        out.push_str(&format!("@{name}\n{body}"));
    }
    out.push_str("@end\n");
    out.into_bytes()
}

fn with(name: &str, body: &str) -> Vec<u8> {
    let mut sections = LINUX.to_vec();
    for section in &mut sections {
        if section.0 == name {
            section.1 = body;
        }
    }
    output(&sections)
}

fn read(bytes: &[u8]) -> Sample {
    sample(bytes, &mut State::default(), 7, Instant::now()).unwrap()
}

fn present(s: &Sample) -> [(&'static str, bool); 9] {
    [
        ("cpu", s.cpu.is_some()),
        ("mem", s.memory.is_some()),
        ("swap", s.swap.is_some()),
        ("disk", s.disk.is_some()),
        ("load", s.load.is_some()),
        ("uptime", s.uptime.is_some()),
        ("cores", s.cores.is_some()),
        ("os", s.os.is_some()),
        ("net", s.network.is_some()),
    ]
}

fn usage(used: u64, total: u64) -> Option<Usage> {
    Some(Usage {
        used: Some(used),
        total,
    })
}

#[test]
fn reads_every_section() {
    let s = read(&output(LINUX));
    assert_eq!(s.at, 7);
    assert_eq!(s.cpu, Some(50.0));
    assert_eq!(s.memory, usage(400 * 1024, 1000 * 1024));
    assert_eq!(s.swap, usage(300 * 1024, 500 * 1024));
    // 500 KiB are available, so the other 500 are not.
    assert_eq!(s.disk, usage(500 * 1024, 1000 * 1024));
    assert_eq!(s.load, Some([0.5, 1.25, 2.0]));
    assert_eq!(s.uptime, Some(12345));
    assert_eq!(s.cores, Some(4));
    assert_eq!(s.os.as_deref(), Some("Test Linux 1"));
    // Rates need a second sample.
    assert_eq!(s.network, None);
}

#[test]
fn each_missing_section_is_only_itself_absent() {
    for (index, (name, _)) in LINUX.iter().enumerate() {
        let mut sections = LINUX.to_vec();
        sections.remove(index);
        let mut state = State::default();
        let start = Instant::now();
        sample(&output(LINUX), &mut state, 0, start).unwrap();
        let s = sample(
            &output(&sections),
            &mut state,
            0,
            start + Duration::from_secs(1),
        )
        .unwrap();
        for (field, is_there) in present(&s) {
            let gone = field == *name || (field == "swap" && *name == "mem");
            // The counters did not move between equal readings.
            let still = field == "cpu";
            assert_eq!(is_there, !gone && !still, "without {name}: {field}");
        }
    }
}

#[test]
fn memory_falls_back_and_clamps() {
    let s = read(&with(
        "mem",
        "MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 10 kB\nCached: 90 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n",
    ));
    assert_eq!(s.memory, usage(800 * 1024, 1000 * 1024));
    assert_eq!(s.swap, None);
    let s = read(&with("mem", "MemTotal: 10 kB\nMemAvailable: 99 kB\n"));
    assert_eq!(s.memory, usage(0, 10 * 1024));
    let s = read(&with("disk", "x 100 999 0 100% /\n"));
    assert_eq!(s.disk, usage(100 * 1024, 100 * 1024));
}

#[test]
fn a_disk_counts_what_cannot_be_written_as_used() {
    let disk = |row: &str| read(&with("disk", &format!("{row}\n"))).disk;
    // Full for ordinary users, with 5% reserved.
    let full = disk("/dev/sda1 1000 950 0 100% /");
    assert_eq!(full, usage(1000 * 1024, 1000 * 1024));
    // BSD, after root has written into the reserve.
    let over = disk("/dev/ada0p2 1000 1050 -50 105% /");
    assert_eq!(over, usage(1000 * 1024, 1000 * 1024));
    assert_eq!(disk("x 1000 100 9999 0% /"), usage(0, 1000 * 1024));
    for row in [
        "x 1000 100 - 1% /",
        "x 1000 100 --5 1% /",
        "x 1000 100 -x 1% /",
        "x 1000 -100 5 1% /",
        "x -1000 100 5 1% /",
    ] {
        assert_eq!(disk(row), None, "{row}");
    }
}

#[test]
fn lines_of_the_login_shell_before_the_script_are_skipped() {
    let after = |before: &str| {
        let mut bytes = before.as_bytes().to_vec();
        bytes.extend(output(LINUX));
        sample(&bytes, &mut State::default(), 0, Instant::now()).map(|s| s.cores)
    };
    assert_eq!(after("Welcome\n"), Ok(Some(4)));
    assert_eq!(after("@unavailable\n\n@cores\n64\n"), Ok(Some(4)));
    // Only so much, and only whole lines.
    assert_eq!(after(&"x\n".repeat(2048)), Ok(Some(4)));
    assert_eq!(after(&"x\n".repeat(2049)), Err(ParseError::Unrecognised));
    assert_eq!(after("no newline"), Err(ParseError::Unrecognised));
}

#[test]
fn hostile_numbers_are_absent() {
    let huge = "99999999999999999999999999";
    let max = u64::MAX.to_string();
    for bad in [
        "-1",
        "+1",
        huge,
        max.as_str(),
        "1e9",
        "abc",
        "",
        "NaN",
        "inf",
    ] {
        let cpu = format!("cpu {bad} 1 1 1\ncpu {bad} 2 2 2\n");
        let mem = format!("MemTotal: {bad} kB\nMemAvailable: 1 kB\nSwapTotal: {bad} kB\n");
        let load = format!("{bad} 1 1\n");
        let uptime = format!("{bad}\n");
        let cores = format!("{bad}\n");
        let disk = format!("x {bad} 1 1 1% /\n");
        let net = format!("eth0: {bad} 0 0 0 0 0 0 0 {bad} 0 0 0 0 0 0 0\n");
        for (name, body) in [
            ("cpu", &cpu),
            ("mem", &mem),
            ("load", &load),
            ("uptime", &uptime),
            ("cores", &cores),
            ("disk", &disk),
            ("net", &net),
        ] {
            // u64::MAX is a valid counter, and only that.
            if bad == max && (name == "cpu" || name == "net") {
                read(&with(name, body));
                continue;
            }
            let s = read(&with(name, body));
            let there = present(&s).iter().any(|(f, p)| *f == name && *p);
            assert!(!there, "{name} took {bad:?}");
        }
    }
    let max = u64::MAX;
    let overflow = format!("cpu {max} {max} 1 1\ncpu {max} {max} 2 2\n");
    assert_eq!(read(&with("cpu", &overflow)).cpu, None);
    assert_eq!(read(&with("cores", "0\n")).cores, None);
}

#[test]
fn counters_that_go_backwards_give_no_value() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let readings = |cpu: &str, rx: u64, tx: u64| {
        let cpu = format!("{cpu}\n{cpu}\n");
        let net = format!("eth0: {rx} 0 0 0 0 0 0 0 {tx} 0 0 0 0 0 0 0\n");
        output(&[("cpu", &cpu), ("net", &net)])
    };
    let mut state = State::default();
    let mut next = |bytes: Vec<u8>, seconds| sample(&bytes, &mut state, 0, at(seconds)).unwrap();
    next(readings("cpu 100 0 100 800", 1000, 1000), 0);
    let s = next(readings("cpu 200 0 100 900", 6000, 2000), 5);
    assert_eq!(s.cpu, Some(50.0));
    assert_eq!(
        s.network,
        Some(Rates {
            received: 1000,
            sent: 200
        })
    );
    // A reboot.
    let s = next(readings("cpu 1 0 1 8", 10, 3000), 10);
    assert_eq!((s.cpu, s.network), (None, None));
    // And it recovers from the new readings.
    let s = next(readings("cpu 2 0 1 9", 510, 3000), 15);
    assert_eq!(s.cpu, Some(50.0));
    assert_eq!(s.network.unwrap().received, 100);
}

#[test]
fn a_new_interface_does_not_count() {
    let start = Instant::now();
    let mut state = State::default();
    let line = |name: &str, n: u64| format!("{name}: {n} 0 0 0 0 0 0 0 {n} 0 0 0 0 0 0 0\n");
    sample(
        &output(&[("net", &line("eth0", 100))]),
        &mut state,
        0,
        start,
    )
    .unwrap();
    let both = line("eth0", 300) + &line("tun0", 1_000_000);
    let s = sample(
        &output(&[("net", &both)]),
        &mut state,
        0,
        start + Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(s.network.unwrap().received, 100);
}

#[test]
fn bsd_sections() {
    let bsd = |boot: &str| {
        let uptime = format!("{boot}\n1700000100\n");
        read(&output(&[
            ("mem", "17179869184\n"),
            ("load", "{ 1.50 1.25 1.00 }\n"),
            ("uptime", &uptime),
            ("cores", "8\n"),
            ("os", "Darwin 23.1.0\n"),
            ("disk", "/dev/disk3s1s1 1000 100 500 17% /\n"),
        ]))
    };
    let s = bsd("{ sec = 1700000000, usec = 123 } Tue Nov 14 22:13:20 2023");
    assert_eq!(s.uptime, Some(100));
    assert_eq!(bsd("1700000000").uptime, Some(100));
    assert_eq!(bsd("1800000000").uptime, None);
    assert_eq!(s.load, Some([1.5, 1.25, 1.0]));
    assert_eq!(
        s.memory,
        Some(Usage {
            used: None,
            total: 17_179_869_184
        })
    );
    assert_eq!((s.swap, s.cpu, s.network), (None, None, None));
    assert_eq!(s.os.as_deref(), Some("Darwin 23.1.0"));
}

#[test]
fn errors_name_no_output() {
    let mut state = State::default();
    let mut fail = |bytes: &[u8]| sample(bytes, &mut state, 0, Instant::now()).err();
    assert_eq!(fail(b""), Some(ParseError::Unrecognised));
    assert_eq!(fail(b"secret banner\n"), Some(ParseError::Unrecognised));
    assert_eq!(fail(b"rs-termix-stats 1"), Some(ParseError::Unrecognised));
    let other = output(&[("unavailable", ""), ("disk", "x 1 1 0 100% /\n")]);
    assert_eq!(fail(&other), Some(ParseError::Unavailable));
    for error in [ParseError::Unavailable, ParseError::Unrecognised] {
        assert!(!format!("{error} {error:?}").contains("secret"));
    }
}

#[test]
fn a_mebibyte_of_output_is_bounded() {
    let mut big = output(LINUX);
    big.extend(std::iter::repeat_n(b'x', 1 << 20));
    assert_eq!(read(&big).cores, Some(4));
    // A section that the limit cuts is not used.
    let long = "x\n".repeat(1 << 19);
    let cut = output(&[("cores", "4\n"), ("os", &long)]);
    let s = read(&cut);
    assert_eq!((s.cores, s.os), (Some(4), None));
}

#[test]
fn every_truncation_parses_without_guessing() {
    let whole = output(LINUX);
    let full = read(&whole);
    for length in 0..whole.len() {
        let Ok(s) = sample(&whole[..length], &mut State::default(), 0, Instant::now()) else {
            continue;
        };
        assert!(s.memory.is_none() || s.memory == full.memory);
        assert!(s.disk.is_none() || s.disk == full.disk);
        assert!(s.uptime.is_none() || s.uptime == full.uptime);
        assert!(s.os.is_none() || s.os == full.os);
    }
}

#[test]
fn markers_inside_values_are_text() {
    let s = read(&with("os", "PRETTY_NAME=\"@end @disk\"\n"));
    assert_eq!(s.os.as_deref(), Some("@end @disk"));
    assert!(s.disk.is_some());
    // A repeated section does not replace the first.
    let mut sections = LINUX.to_vec();
    sections.push(("cores", "64\n"));
    assert_eq!(read(&output(&sections)).cores, Some(4));
}

#[test]
fn the_os_name_is_cleaned() {
    let name = |value: &str| read(&with("os", &format!("PRETTY_NAME={value}\n"))).os;
    assert_eq!(
        name("\"\u{1b}[31mRed\u{1b}[0m \u{7}Hat\r\t\u{202e}9\u{0}\"").as_deref(),
        Some("Red Hat 9")
    );
    assert_eq!(
        name(r#""a \"b\" \\ \$(reboot) \n""#).as_deref(),
        Some(r#"a "b" \ $(reboot) \n"#)
    );
    assert_eq!(name("'Single'").as_deref(), Some("Single"));
    assert_eq!(name("Bare").as_deref(), Some("Bare"));
    assert_eq!(name("\"").as_deref(), Some("\""));
    assert_eq!(name("\"\u{1b}\""), None);
    let long = name(&"é ".repeat(200)).unwrap();
    assert_eq!(long.chars().count(), 63);
    assert_eq!(name(&"x".repeat(200)).unwrap().len(), 64);
}

#[test]
fn the_json_has_the_contract_names() {
    let json = serde_json::to_value(read(&output(LINUX))).unwrap();
    let mut keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "at", "cores", "cpu", "disk", "load", "memory", "network", "os", "swap", "uptime"
        ]
    );
}

#[test]
fn the_script_has_every_marker_and_unix_newlines() {
    assert!(!COLLECT.contains('\r'));
    for marker in MARKERS {
        let marker = format!("echo {}", std::str::from_utf8(marker).unwrap());
        assert!(COLLECT.contains(&marker), "{marker}");
    }
}

#[test]
fn real_systems() {
    for (bytes, os) in [
        (
            &include_bytes!("../testdata/collect-debian-bookworm.txt")[..],
            "Debian GNU/Linux 12",
        ),
        (
            include_bytes!("../testdata/collect-debian-trixie.txt"),
            "Debian GNU/Linux 13",
        ),
        (
            include_bytes!("../testdata/collect-ubuntu-24.04.txt"),
            "Ubuntu 24.04",
        ),
        (
            include_bytes!("../testdata/collect-fedora-45.txt"),
            "Fedora Linux 45",
        ),
        (
            include_bytes!("../testdata/collect-alpine-busybox.txt"),
            "Alpine Linux",
        ),
    ] {
        let mut state = State::default();
        let start = Instant::now();
        let first = sample(bytes, &mut state, 0, start).unwrap();
        for (field, there) in present(&first) {
            assert_eq!(there, field != "net", "{os}: {field}");
        }
        assert!(first.os.unwrap().starts_with(os));
        let second = sample(bytes, &mut state, 0, start + Duration::from_secs(5)).unwrap();
        assert_eq!(second.network, Some(Rates::default()), "{os}");
    }
}
