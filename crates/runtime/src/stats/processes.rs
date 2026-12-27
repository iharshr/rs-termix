//! Parser of `processes.sh`: the five processes that use the most CPU and the
//! five that use the most memory, by short kernel name. Names are chosen by
//! the processes themselves and are not trusted.

use super::{
    PROCESS_OUTPUT_LIMIT,
    parse::{ParseError, after_version, cpu_line, decimal, number, percent, printable, words},
};
use serde::Serialize;
use std::collections::BTreeMap;

const VERSION: &[u8] = b"rs-termix-processes 1";
const MARKERS: [&[u8]; 9] = [
    b"@linux", b"@bsd", b"@mem", b"@page", b"@cores", b"@cpu", b"@procs", b"@ps", b"@end",
];
/// Where the script cuts each list of processes.
const CUT: usize = 500_000;
const TOP: usize = 5;
const NAME: usize = 32;
/// The longest name the kernel puts between the parentheses.
const NAME_WINDOW: usize = 64;
/// The longest name a program can give itself. Only such a name can hold a
/// newline, so a cut record cannot swallow the lines after it.
const OWN_NAME: usize = 15;
const RECORD_TAIL: usize = 1024;
/// Numbers after the state letter. A kernel writes about 50, so a record with
/// fewer was cut, and a name is too short to fake them.
const TAIL_FIELDS: usize = 36;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Process {
    pub pid: u32,
    pub name: String,
    /// Percent of all CPUs, or of all memory.
    pub share: f32,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Processes {
    pub at: i64,
    pub cpu: Vec<Process>,
    pub memory: Vec<Process>,
    /// The account sees only its own processes.
    pub own_only: bool,
    /// Some of the list was cut or could not be read, so a busier or larger
    /// process than those shown may be missing.
    pub partial: bool,
}

/// One `/proc/PID/stat` record.
struct Stat<'a> {
    pid: u32,
    name: &'a [u8],
    /// User and system time.
    ticks: u64,
    /// Start time. It tells a reused PID from the process seen before.
    started: u64,
    resident_pages: u64,
}

/// One reading of all processes and of the CPU counters just before it.
#[derive(Default)]
struct Reading<'a> {
    total: Option<u64>,
    processes: BTreeMap<u32, Stat<'a>>,
}

#[derive(Default)]
struct Output<'a> {
    memory: Option<u64>,
    page: Option<u64>,
    cores: Option<u64>,
    readings: Vec<Reading<'a>>,
    /// Lines of `ps`, on systems without `/proc`.
    listed: Vec<&'a [u8]>,
    partial: bool,
}

/// Reads one run of `processes.sh`. `at` is copied into the result.
pub(crate) fn processes(output: &[u8], at: i64) -> Result<Processes, ParseError> {
    let output = output.get(..PROCESS_OUTPUT_LIMIT).unwrap_or(output);
    let output = after_version(output, VERSION).ok_or(ParseError::Unrecognised)?;
    let output = read(output)?;
    let (cpu, memory, own_only) = if output.listed.is_empty() {
        from_proc(&output)
    } else {
        from_ps(&output)
    };
    Ok(Processes {
        at,
        cpu: top(cpu),
        memory: top(memory),
        own_only,
        partial: output.partial,
    })
}

/// Whether PID 1 is missing from a list that has other processes: then only the
/// account's own were visible.
pub(crate) fn only_own(mut pids: impl Iterator<Item = u32>) -> bool {
    pids.next()
        .is_some_and(|first| first != 1 && pids.all(|pid| pid != 1))
}

/// Walks the output from the start. Records are taken whole, so a marker or a
/// newline inside a `/proc` name is part of that name.
///
/// `ps` has no such framing: once its list is open, only the script's last line
/// closes it. A name with a newline can therefore still add a line that looks
/// like a process of its own, which this format cannot tell apart.
fn read(mut rest: &[u8]) -> Result<Output<'_>, ParseError> {
    let mut out = Output::default();
    let mut section: &[u8] = b"";
    // What was left when the section opened.
    let mut opened = rest.len();
    let mut first = true;
    while !rest.is_empty() {
        if section == b"@procs"
            && let Some((stat, after)) = record(rest)
        {
            if let Some(reading) = out.readings.last_mut() {
                reading.processes.insert(stat.pid, stat);
            }
            rest = after;
            continue;
        }
        let left = rest.len();
        let Some(end) = rest.iter().position(|b| *b == b'\n') else {
            break;
        };
        let Some((line, after)) = rest.split_at_checked(end + 1) else {
            break;
        };
        rest = after;
        let line = line.trim_ascii();
        // The script says this instead of any list, never later.
        if std::mem::take(&mut first) && line == b"@unavailable" {
            return Err(ParseError::Unavailable);
        }
        let marker = if section == b"@ps" {
            line == b"@end" && rest.is_empty()
        } else {
            MARKERS.contains(&line)
        };
        if marker {
            // A list ends with the script's own newline, after at most `CUT`.
            if matches!(section, b"@procs" | b"@ps") && opened.saturating_sub(left) > CUT {
                out.partial = true;
            }
            if line == b"@cpu" {
                out.readings.push(Reading::default());
            }
            section = line;
            opened = rest.len();
            continue;
        }
        match section {
            b"@mem" => {
                let kib = words(line).nth(1);
                out.memory = kib.and_then(|w| number(w, u64::MAX / 1024));
            }
            // A number of bytes, or `KernelPageSize:  4 kB`.
            b"@page" => {
                out.page = number(line, 1 << 30).or_else(|| {
                    let kib = words(line).nth(1)?;
                    number(kib, 1 << 20).map(|kib| kib * 1024)
                });
            }
            b"@cores" => out.cores = number(line, 65_536),
            b"@cpu" => {
                if let Some(reading) = out.readings.last_mut() {
                    reading.total = cpu_line(line).map(|(total, _)| total);
                }
            }
            // Not a whole record.
            b"@procs" if !line.is_empty() => out.partial = true,
            b"@ps" if !line.is_empty() => out.listed.push(line),
            _ => {}
        }
    }
    // The whole output was not read.
    out.partial |= section != b"@end";
    Ok(out)
}

/// A record at the start of `input`, and what follows it. The name is between
/// the first `(` and the last `)` that the rest of a record follows.
fn record(input: &[u8]) -> Option<(Stat<'_>, &[u8])> {
    let open = input.iter().take(12).position(|b| *b == b'(')?;
    let pid = number(input.get(..open)?.strip_suffix(b" ")?, u32::MAX.into())?;
    let pid = u32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let body = input.get(open + 1..)?;
    let window = body.get(..body.len().min(NAME_WINDOW + 1))?;
    window
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, b)| **b == b')')
        .find_map(|(close, _)| {
            let name = body.get(..close)?;
            if name.len() > OWN_NAME && name.contains(&b'\n') {
                return None;
            }
            let (ticks, started, resident_pages, after) = tail(body.get(close + 1..)?)?;
            let stat = Stat {
                pid,
                name,
                ticks,
                started,
                resident_pages,
            };
            Some((stat, after))
        })
}

/// What follows the name: ` S 1 2 3 ...` up to the newline.
fn tail(input: &[u8]) -> Option<(u64, u64, u64, &[u8])> {
    let [b' ', state, b' ', fields @ ..] = input else {
        return None;
    };
    if !state.is_ascii_alphabetic() {
        return None;
    }
    let end = fields.iter().take(RECORD_TAIL).position(|b| *b == b'\n')?;
    let (line, after) = fields.split_at_checked(end)?;
    let (mut user, mut system, mut started, mut resident) = (None, None, None, None);
    let mut count = 0;
    for (index, word) in words(line).enumerate() {
        let digits = word.strip_prefix(b"-").unwrap_or(word);
        let value = number(digits, u64::MAX)?;
        let value = (digits.len() == word.len()).then_some(value);
        // Index 0 is field 4 of proc(5).
        match index {
            10 => user = value,
            11 => system = value,
            18 => started = value,
            20 => resident = value,
            _ => {}
        }
        count += 1;
    }
    if count < TAIL_FIELDS {
        return None;
    }
    let ticks = user?.checked_add(system?)?;
    Some((ticks, started?, resident?, after.get(1..)?))
}

fn process(pid: u32, name: &[u8], share: f32) -> Process {
    let mut name = printable(name, NAME);
    if name.is_empty() {
        name.push('?');
    }
    Process { pid, name, share }
}

fn from_proc(output: &Output<'_>) -> (Vec<Process>, Vec<Process>, bool) {
    // With a single reading there is no time between the two, so no CPU share,
    // and the memory list still stands.
    let mut listed = output.readings.iter().filter(|r| !r.processes.is_empty());
    let Some(first) = listed.next() else {
        return Default::default();
    };
    let second = listed.next_back().unwrap_or(first);
    let elapsed = first
        .total
        .zip(second.total)
        .and_then(|(a, b)| b.checked_sub(a))
        .filter(|elapsed| *elapsed > 0);
    let cpu = second.processes.values().filter_map(|now| {
        let before = first.processes.get(&now.pid)?;
        if before.started != now.started {
            return None;
        }
        let used = now.ticks.checked_sub(before.ticks)?;
        let share = percent(used as f64, elapsed? as f64);
        Some(process(now.pid, now.name, share))
    });
    let sizes = output.memory.filter(|kib| *kib > 0).zip(output.page);
    let memory = second.processes.values().filter_map(|stat| {
        let (kib, page) = sizes?;
        let used = stat.resident_pages as f64 * page as f64;
        let share = percent(used, kib as f64 * 1024.0);
        Some(process(stat.pid, stat.name, share))
    });
    let own = only_own(first.processes.keys().copied());
    (cpu.collect(), memory.collect(), own)
}

/// `pid pcpu pmem name`. `ps` counts CPU per core, so it is divided by the
/// number of cores to mean the same as on Linux. Without that number there is no
/// CPU list.
fn from_ps(output: &Output<'_>) -> (Vec<Process>, Vec<Process>, bool) {
    let cores = output.cores.filter(|c| *c > 0).map(|c| c as f64);
    let (mut cpu, mut memory) = (Vec::new(), Vec::new());
    for line in &output.listed {
        let mut rest = *line;
        let mut word = || {
            rest = rest.trim_ascii_start();
            let end = rest.iter().position(u8::is_ascii_whitespace)?;
            let (word, after) = rest.split_at_checked(end)?;
            rest = after;
            Some(word)
        };
        let (Some(pid), Some(pcpu), Some(pmem)) = (word(), word(), word()) else {
            continue;
        };
        let pid = number(pid, u32::MAX.into()).and_then(|pid| u32::try_from(pid).ok());
        let (Some(pid), Some(pcpu), Some(pmem)) =
            (pid, decimal(pcpu, 10_000_000.0), decimal(pmem, 10_000.0))
        else {
            continue;
        };
        let name = rest.trim_ascii();
        if let Some(cores) = cores {
            cpu.push(process(pid, name, percent(pcpu.into(), cores * 100.0)));
        }
        memory.push(process(pid, name, percent(pmem.into(), 100.0)));
    }
    let own = only_own(memory.iter().map(|p| p.pid));
    (cpu, memory, own)
}

/// The largest shares first, then the lowest PID.
fn top(mut processes: Vec<Process>) -> Vec<Process> {
    processes.sort_by(|a, b| b.share.total_cmp(&a.share).then(a.pid.cmp(&b.pid)));
    processes.truncate(TOP);
    processes
}

#[cfg(test)]
mod tests;
