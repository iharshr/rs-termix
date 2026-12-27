use super::*;
use crate::stats::PROCESSES;

/// A record as the kernel writes it, with `name` between the parentheses.
fn stat(pid: u32, name: &str, ticks: u64, started: u64, pages: u64) -> String {
    let mut fields = vec!["0".to_string(); 49];
    fields[10] = ticks.to_string();
    fields[18] = started.to_string();
    fields[20] = pages.to_string();
    fields[4] = "-1".into();
    format!("{pid} ({name}) S {}\n", fields.join(" "))
}

fn linux(total: [u64; 2], first: &str, second: &str) -> Vec<u8> {
    format!(
        "rs-termix-processes 1\n@linux\n@mem\nMemTotal: 4000 kB\n@page\n4096\n\
         @cpu\ncpu {} 0 0 0\n@procs\n{first}\n@cpu\ncpu {} 0 0 0\n@procs\n{second}\n@end\n",
        total[0], total[1]
    )
    .into_bytes()
}

fn names(list: &[Process]) -> Vec<(u32, &str)> {
    list.iter().map(|p| (p.pid, p.name.as_str())).collect()
}

fn read(bytes: &[u8]) -> Processes {
    processes(bytes, 3).unwrap()
}

#[test]
fn ranks_five_by_cpu_and_by_memory() {
    let set = |used: u64| {
        (1..=8)
            .map(|pid| {
                let ticks = used * u64::from(pid);
                stat(pid, &format!("p{pid}"), ticks, 1, u64::from(9 - pid) * 100)
            })
            .collect::<String>()
    };
    let p = read(&linux([1000, 2000], &set(0), &set(10)));
    assert_eq!(p.at, 3);
    assert!(!p.own_only);
    assert_eq!(
        p.cpu.iter().map(|p| p.pid).collect::<Vec<_>>(),
        [8, 7, 6, 5, 4]
    );
    assert_eq!(p.cpu[0].share, 8.0);
    assert_eq!(
        p.memory.iter().map(|p| p.pid).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    // 800 pages of 4 KiB of 4000 KiB.
    assert_eq!(p.memory[0].share, 80.0);
}

#[test]
fn a_vanished_or_reused_pid_has_no_cpu_share() {
    let first = stat(1, "init", 0, 1, 1) + &stat(2, "gone", 0, 1, 999) + &stat(3, "old", 500, 1, 1);
    let second = stat(1, "init", 1, 1, 1)
        + &stat(3, "new", 900, 2, 1)
        + &stat(4, "born", 900, 2, 1)
        + &stat(1000, "back", 0, 1, 1);
    let p = read(&linux([0, 100], &first, &second));
    assert_eq!(names(&p.cpu), [(1, "init")]);
    assert_eq!(
        names(&p.memory),
        [(1, "init"), (3, "new"), (4, "born"), (1000, "back")]
    );
}

#[test]
fn counters_that_go_backwards_give_no_cpu_share() {
    let first = stat(1, "a", 100, 1, 1) + &stat(2, "b", 100, 1, 1);
    let second = stat(1, "a", 50, 1, 1) + &stat(2, "b", 150, 1, 1);
    assert_eq!(
        names(&read(&linux([0, 100], &first, &second)).cpu),
        [(2, "b")]
    );
    let p = read(&linux([100, 50], &first, &second));
    assert!(p.cpu.is_empty());
    assert_eq!(p.memory.len(), 2);
}

#[test]
fn names_may_hold_anything() {
    let hostile = [
        ("a b c", "a b c"),
        (") R 1 2 3 (", ") R 1 2 3 ("),
        ("x\ny) z", "x y) z"),
        ("\n@end\n", "@end"),
        ("@cpu\n@procs", "@cpu @procs"),
        ("\u{1b}[2J\u{7}", "?"),
        ("x) S 0\n9 (y", "x) S 0 9 (y"),
        ("", "?"),
    ];
    for (name, shown) in hostile {
        let set = stat(1, "init", 0, 1, 0) + &stat(5, name, 0, 1, 10) + &stat(6, "after", 0, 1, 5);
        let p = read(&linux([0, 100], &set, &set));
        assert_eq!(
            names(&p.memory),
            [(5, shown), (6, "after"), (1, "init")],
            "{name:?}"
        );
    }
    let long = "n".repeat(60);
    let set = stat(1, &long, 0, 1, 1);
    assert_eq!(
        read(&linux([0, 1], &set, &set)).memory[0].name,
        "n".repeat(32)
    );
}

#[test]
fn hostile_and_truncated_records_are_skipped() {
    let good = stat(1, "init", 0, 1, 1);
    let huge = "9".repeat(40);
    let bad = [
        stat(0, "zero", 0, 1, 1),
        stat(2, "n", 0, 1, 1).replace("2 (", "-2 ("),
        stat(2, "n", 0, 1, 1).replace("2 (", "4294967296 ("),
        stat(2, "n", 0, 1, 1).replacen(" -1 ", " x ", 1),
        stat(2, "n", 0, 1, 1).replacen(" -1 ", &format!(" {huge} "), 1),
        "2 (short) S 1 2 3\n".into(),
        "2 (\n".into(),
        "garbage\n".into(),
    ]
    .concat();
    let set = bad + &good;
    assert_eq!(
        names(&read(&linux([0, 1], &set, &set)).memory),
        [(1, "init")]
    );
    let whole = linux([0, 100], &good, &good);
    let text = String::from_utf8(whole.clone()).unwrap();
    // Where the first and the second record are complete.
    let first = text.find(&good).unwrap() + good.len();
    let second = text.rfind(&good).unwrap() + good.len();
    for length in 0..=whole.len() {
        let Ok(p) = processes(&whole[..length], 0) else {
            assert!(length < "rs-termix-processes 1\n".len());
            continue;
        };
        let init: &[(u32, &str)] = &[(1, "init")];
        let none: &[(u32, &str)] = &[];
        let memory = if length >= first { init } else { none };
        let cpu = if length >= second { init } else { none };
        assert_eq!(names(&p.memory), memory, "{length}");
        assert_eq!(names(&p.cpu), cpu, "{length}");
        assert_eq!(p.partial, length < whole.len(), "{length}");
    }
}

#[test]
fn each_missing_part_costs_only_what_needs_it() {
    let set = stat(1, "init", 0, 1, 1);
    let whole = String::from_utf8(linux([0, 100], &set, &set)).unwrap();
    let p = read(whole.as_bytes());
    assert_eq!((p.cpu.len(), p.memory.len(), p.partial), (1, 1, false));
    let second = whole.rfind("@cpu\n").unwrap();
    let without = |part: &str| whole.replacen(part, "", 1);
    // What is left out, and whether each list stays.
    let cases = [
        ("memory", without("@mem\nMemTotal: 4000 kB\n"), true, false),
        ("page size", without("@page\n4096\n"), true, false),
        ("first @cpu", without("@cpu\n"), false, true),
        ("first counters", without("cpu 0 0 0 0\n"), false, true),
        ("second counters", without("cpu 100 0 0 0\n"), false, true),
        (
            "second @cpu",
            whole[..second].to_string() + &whole[second + 5..],
            false,
            true,
        ),
        (
            "second reading",
            whole[..second].to_string() + "@end\n",
            false,
            true,
        ),
        ("cores, unused on Linux", whole.clone(), true, true),
    ];
    for (name, output, cpu, memory) in cases {
        let p = read(output.as_bytes());
        assert_eq!(
            (!p.cpu.is_empty(), !p.memory.is_empty()),
            (cpu, memory),
            "without {name}"
        );
    }
    let ps = "rs-termix-processes 1\n@bsd\n@cores\n4\n@ps\n 1 1.0 1.0 init\n\n@end\n";
    for without in ["@cores\n4\n", "4\n"] {
        let p = read(ps.replace(without, "").as_bytes());
        assert_eq!((p.cpu.len(), p.memory.len()), (0, 1), "{without:?}");
    }
}

/// A list of one record and as many more as fit in `length` bytes exactly.
fn filled(length: usize) -> String {
    let small = stat(1, "init", 0, 1, 1);
    let mut set = String::new();
    let mut pid = 1000;
    while set.len() + 2 * small.len() + 100 < length {
        set += &stat(pid, "p", 0, 1, 1);
        pid += 1;
    }
    let room = length - set.len() - stat(2, "", 0, 1, 1).len();
    // Longer numbers make the last record fill the rest.
    let mut last = stat(2, "", 0, 1, 1);
    last.insert_str(last.len() - 1, &" 0".repeat(room / 2));
    if room % 2 == 1 {
        last.insert(last.len() - 1, ' ');
    }
    set + &last
}

#[test]
fn a_cut_list_is_said_to_be_partial() {
    assert_eq!(PROCESSES.matches(&format!("head -c {CUT}")).count(), 2);
    let small = stat(1, "init", 0, 1, 1);
    let under = filled(CUT - 1);
    assert_eq!(under.len(), CUT - 1);
    assert!(!read(&linux([0, 100], &under, &under)).partial);
    // What `head -c` leaves of a longer list, in either reading.
    let longer = filled(CUT - 20) + &stat(9999, "busy", 90, 1, 9999);
    let cut = &longer[..CUT];
    for (first, second) in [(cut, small.as_str()), (small.as_str(), cut)] {
        assert!(read(&linux([0, 100], first, second)).partial);
    }
    // A cut between two records leaves no broken one, only the size.
    let between = filled(CUT);
    assert!(read(&linux([0, 100], &between, &small)).partial);
    // A record that was cut early on.
    let broken = small.clone() + "2 (bro";
    assert!(read(&linux([0, 100], &broken, &small)).partial);
    let ps = |rows: usize| {
        let row = "    1   1.0  1.0 init\n";
        let mut list = row.repeat(rows);
        list.truncate(CUT);
        format!("rs-termix-processes 1\n@bsd\n@cores\n4\n@ps\n{list}\n@end\n")
    };
    assert!(!read(ps(10).as_bytes()).partial);
    assert!(read(ps(CUT / 20).as_bytes()).partial);
}

#[test]
fn a_ps_name_with_a_newline_is_only_data() {
    for marker in ["@unavailable", "@end", "@procs", "@cpu", "@ps", "@cores"] {
        let bytes = format!(
            "rs-termix-processes 1\n@bsd\n@cores\n4\n@ps\n 1 0.0 0.1 init\n \
             9 0.0 0.1 x\n{marker}\n 10 50.0 9.0 busy\n\n@end\n"
        );
        let p = read(bytes.as_bytes());
        assert_eq!(p.cpu[0].pid, 10, "{marker}");
        assert_eq!(p.memory.len(), 3, "{marker}");
        assert!(!p.partial, "{marker}");
    }
}

#[test]
fn lines_of_the_login_shell_before_the_script_are_skipped() {
    let set = stat(1, "init", 0, 1, 1);
    let mut bytes = b"Welcome\n@unavailable\n".to_vec();
    bytes.extend(linux([0, 100], &set, &set));
    assert_eq!(names(&read(&bytes).cpu), [(1, "init")]);
}

#[test]
fn a_mebibyte_of_output_is_bounded() {
    for junk in [
        "1 () S ".repeat(200_000),
        "(".repeat(1 << 21),
        "1 (\n".repeat(400_000),
    ] {
        let bytes = linux([0, 1], &junk, &junk);
        assert!(read(&bytes).memory.is_empty());
    }
}

#[test]
fn only_own_processes_are_noticed() {
    let own = stat(50, "sh", 0, 1, 1) + &stat(51, "cat", 0, 1, 1);
    assert!(read(&linux([0, 1], &own, &own)).own_only);
    assert!(!only_own([1, 50].into_iter()));
    assert!(!only_own([50, 1].into_iter()));
    assert!(only_own([50].into_iter()));
    assert!(!only_own(std::iter::empty()));
}

#[test]
fn reads_ps() {
    let bytes = b"rs-termix-processes 1\n@bsd\n@cores\n4\n@ps\n    1   0.0  0.1 launchd\n  200 200.0 12.5 Google Chrome He\n  300   4.0 50.0 \x1b[31mred\n  bad line\n  400 -1.0 1.0 neg\n\n@end\n";
    let p = read(bytes);
    assert_eq!(
        names(&p.cpu),
        [(200, "Google Chrome He"), (300, "red"), (1, "launchd")]
    );
    assert_eq!(p.cpu[0].share, 50.0);
    assert_eq!(names(&p.memory)[0], (300, "red"));
    assert!(!p.own_only);
}

#[test]
fn errors_name_no_output() {
    let fail = |bytes: &[u8]| processes(bytes, 0).err();
    assert_eq!(fail(b"secret\n"), Some(ParseError::Unrecognised));
    let other = b"rs-termix-processes 1\n@unavailable\n@end\n";
    assert_eq!(fail(other), Some(ParseError::Unavailable));
}

#[test]
fn the_script_reads_no_arguments() {
    assert!(!PROCESSES.contains('\r'));
    for word in ["cmdline", "environ", "args", "command="] {
        let code = PROCESSES.lines().filter(|l| !l.starts_with('#'));
        assert!(code.into_iter().all(|l| !l.contains(word)), "{word}");
    }
}

#[test]
fn real_systems() {
    for (system, bytes) in [
        (
            "bookworm",
            &include_bytes!("../testdata/processes-debian-bookworm.txt")[..],
        ),
        (
            "trixie",
            include_bytes!("../testdata/processes-debian-trixie.txt"),
        ),
        (
            "ubuntu",
            include_bytes!("../testdata/processes-ubuntu-24.04.txt"),
        ),
        (
            "fedora",
            include_bytes!("../testdata/processes-fedora-45.txt"),
        ),
        (
            "alpine",
            include_bytes!("../testdata/processes-alpine-busybox.txt"),
        ),
    ] {
        let p = read(bytes);
        assert!(!p.own_only && !p.partial, "{system}");
        // The containers ran a busy loop and a script with a newline in its name.
        assert_eq!(p.cpu[0].name, "busy) (x", "{system}");
        assert!(p.cpu[0].share > 1.0, "{system}");
        assert_eq!(p.memory.len(), 5, "{system}");
        assert!(p.memory.iter().all(|p| p.share > 0.0), "{system}");
        assert!(
            p.cpu
                .iter()
                .chain(&p.memory)
                .all(|p| !p.name.contains('\n')),
            "{system}"
        );
    }
}
