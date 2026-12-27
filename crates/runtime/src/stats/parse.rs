//! Parser of `collect.sh`. The output comes from a remote host and is not
//! trusted: it is bounded, a section that does not parse is absent, and no
//! error carries any of it.

use super::{OUTPUT_LIMIT, Rates, Sample, Usage};
use std::{collections::BTreeMap, fmt, time::Instant};

const VERSION: &[u8] = b"rs-termix-stats 1";
const MARKERS: [&[u8]; 10] = [
    b"@cpu",
    b"@mem",
    b"@load",
    b"@uptime",
    b"@cores",
    b"@os",
    b"@net",
    b"@unavailable",
    b"@disk",
    b"@end",
];
/// Largest byte count or counter accepted. JavaScript reads it exactly.
const MAX_NUMBER: u64 = (1 << 53) - 1;
const MAX_CORES: u64 = 65_536;
const MAX_UPTIME: u64 = 100 * 366 * 86_400;
const MAX_LOAD: f32 = 1_000_000.0;
const MAX_INTERFACES: usize = 256;
const OS_NAME: usize = 64;
/// What a login shell may print before the script's first line.
const PREAMBLE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    /// The script ran and this system has nothing to report.
    Unavailable,
    /// The output does not start as the script's does.
    Unrecognised,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "Stats are not available for this system",
            Self::Unrecognised => "The server did not answer with stats",
        })
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Copy)]
struct Ticks {
    total: u64,
    idle: u64,
}

impl Ticks {
    /// Busy share since `before`. Nothing if a counter did not move forwards.
    fn since(self, before: Self) -> Option<f32> {
        let total = self.total.checked_sub(before.total)?;
        let idle = self.idle.checked_sub(before.idle)?;
        (total > 0).then(|| percent(total.saturating_sub(idle) as f64, total as f64))
    }
}

#[derive(Clone)]
struct Traffic {
    at: Instant,
    interfaces: BTreeMap<Vec<u8>, (u64, u64)>,
}

/// What the next sample of the same host is compared with. The caller keeps one
/// per connection and starts again from the default after a reconnect.
#[derive(Clone, Default)]
pub(crate) struct State {
    cpu: Option<Ticks>,
    traffic: Option<Traffic>,
}

pub(crate) fn percent(part: f64, whole: f64) -> f32 {
    let value = part / whole * 100.0;
    if value.is_finite() {
        value.clamp(0.0, 100.0) as f32
    } else {
        0.0
    }
}

/// Text from the host, made safe to show: no escape sequences, control or
/// invisible direction characters, single spaces, at most `max` characters.
pub(crate) fn printable(bytes: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    let (mut length, mut space) = (0, false);
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A control sequence ends at its first letter or symbol.
            if chars.next_if_eq(&'[').is_some() {
                while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
            continue;
        }
        if c.is_whitespace() {
            space = length > 0;
            continue;
        }
        if c.is_control() || invisible(c) {
            continue;
        }
        if length + usize::from(space) >= max {
            break;
        }
        if space {
            out.push(' ');
            length += 1;
            space = false;
        }
        out.push(c);
        length += 1;
    }
    out
}

fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// Digits only, up to `max`.
pub(crate) fn number(token: &[u8], max: u64) -> Option<u64> {
    if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = std::str::from_utf8(token).ok()?.parse().ok()?;
    (value <= max).then_some(value)
}

/// Digits with at most one point, up to `max`.
pub(crate) fn decimal(token: &[u8], max: f32) -> Option<f32> {
    if token.len() > 16 || !token.iter().all(|b| b.is_ascii_digit() || *b == b'.') {
        return None;
    }
    let value: f32 = std::str::from_utf8(token).ok()?.parse().ok()?;
    (value <= max).then_some(value)
}

pub(crate) fn words(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    line.split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
}

/// What follows the version line. That is a whole line, the first one unless the
/// login shell printed something of its own before the script ran.
pub(crate) fn after_version<'a>(output: &'a [u8], version: &[u8]) -> Option<&'a [u8]> {
    let mut offset = 0;
    for line in output.split_inclusive(|b| *b == b'\n') {
        if offset > PREAMBLE {
            break;
        }
        offset += line.len();
        if line.strip_suffix(b"\n") == Some(version) {
            return output.get(offset..);
        }
    }
    None
}

/// The lines of each section that the next marker closes. The first of two
/// sections with one name wins.
fn sections(output: &[u8]) -> Result<BTreeMap<&[u8], Vec<&[u8]>>, ParseError> {
    let output = output.get(..OUTPUT_LIMIT).unwrap_or(output);
    // A line without its newline was cut and is not used.
    let lines = after_version(output, VERSION)
        .ok_or(ParseError::Unrecognised)?
        .split_inclusive(|b| *b == b'\n')
        .filter_map(|line| line.strip_suffix(b"\n"));
    let mut found = BTreeMap::new();
    let mut open: Option<(&[u8], Vec<&[u8]>)> = None;
    for line in lines {
        if MARKERS.contains(&line) {
            if let Some((name, body)) = open.take() {
                found.entry(name).or_insert(body);
            }
            if line == b"@unavailable" {
                return Err(ParseError::Unavailable);
            }
            open = Some((line, Vec::new()));
        } else if let Some((_, body)) = &mut open {
            body.push(line);
        }
    }
    Ok(found)
}

/// Reads one run of `collect.sh`. `at` is copied into the sample and `now` is
/// when the output arrived, for the network rates. `state` is only changed by
/// the sections that parse.
pub(crate) fn sample(
    output: &[u8],
    state: &mut State,
    at: i64,
    now: Instant,
) -> Result<Sample, ParseError> {
    let found = sections(output)?;
    let section = |name: &str| found.get(name.as_bytes()).map(Vec::as_slice);
    let (memory, swap) = section("@mem").map(memory).unwrap_or_default();
    Ok(Sample {
        at,
        cpu: section("@cpu").and_then(|lines| cpu(lines, state)),
        cores: section("@cores").and_then(cores),
        memory,
        swap,
        disk: section("@disk").and_then(disk),
        load: section("@load").and_then(load),
        uptime: section("@uptime").and_then(uptime),
        network: section("@net").and_then(|lines| network(lines, state, now)),
        os: section("@os").and_then(os),
    })
}

/// The first eight counters of the `cpu` line. Guest time is part of user time.
pub(crate) fn cpu_line(line: &[u8]) -> Option<(u64, u64)> {
    let mut words = words(line);
    if words.next() != Some(b"cpu") {
        return None;
    }
    let (mut total, mut idle, mut count) = (0u64, 0u64, 0);
    for (index, word) in words.take(8).enumerate() {
        let value = number(word, u64::MAX)?;
        total = total.checked_add(value)?;
        if index == 3 || index == 4 {
            idle = idle.checked_add(value)?;
        }
        count += 1;
    }
    (count >= 4).then_some((total, idle))
}

/// Against the previous sample, or the first of the two readings without one.
fn cpu(lines: &[&[u8]], state: &mut State) -> Option<f32> {
    let [first, second] = lines else { return None };
    let ticks = |line| cpu_line(line).map(|(total, idle)| Ticks { total, idle });
    let (first, second) = (ticks(first)?, ticks(second)?);
    second.since(state.cpu.replace(second).unwrap_or(first))
}

/// Memory and swap, from `/proc/meminfo` or from a bare total in bytes.
fn memory(lines: &[&[u8]]) -> (Option<Usage>, Option<Usage>) {
    if let [line] = lines
        && let Some(total) = number(line, MAX_NUMBER)
    {
        let memory = (total > 0).then_some(Usage { used: None, total });
        return (memory, None);
    }
    let field = |name: &str| {
        lines.iter().find_map(|line| {
            let mut words = words(line);
            if words.next()? != name.as_bytes() {
                return None;
            }
            number(words.next()?, MAX_NUMBER / 1024).map(|kib| kib * 1024)
        })
    };
    let usage = |total: Option<u64>, free: Option<u64>| {
        let (total, free) = (total.filter(|t| *t > 0)?, free?);
        Some(Usage {
            used: Some(total.saturating_sub(free)),
            total,
        })
    };
    let available = field("MemAvailable:").or_else(|| {
        field("MemFree:")?
            .checked_add(field("Buffers:")?)?
            .checked_add(field("Cached:")?)
    });
    (
        usage(field("MemTotal:"), available),
        usage(field("SwapTotal:"), field("SwapFree:")),
    )
}

/// `0.10 0.20 0.30 1/99 123` on Linux, `{ 0.10 0.20 0.30 }` or bare on BSD.
fn load(lines: &[&[u8]]) -> Option<[f32; 3]> {
    let mut words = words(lines.first()?).filter(|w| *w != b"{");
    let mut next = || decimal(words.next()?, MAX_LOAD);
    Some([next()?, next()?, next()?])
}

/// Seconds: `/proc/uptime`, or the boot time and then the time now.
fn uptime(lines: &[&[u8]]) -> Option<u64> {
    let seconds = match lines {
        [proc] => {
            let first = words(proc).next()?;
            number(first.split(|b| *b == b'.').next()?, MAX_UPTIME)?
        }
        [boot, now] => {
            // `{ sec = 1700000000, usec = 0 } ...`, or only the number.
            let mut words = words(boot);
            let first = words.next()?;
            let boot = if first == b"{" {
                let (name, equals) = (words.next()?, words.next()?);
                if name != b"sec" || equals != b"=" {
                    return None;
                }
                words.next()?.strip_suffix(b",")?
            } else {
                first
            };
            number(now, MAX_NUMBER)?.checked_sub(number(boot, MAX_NUMBER)?)?
        }
        _ => return None,
    };
    (seconds <= MAX_UPTIME).then_some(seconds)
}

fn cores(lines: &[&[u8]]) -> Option<u32> {
    let [line] = lines else { return None };
    let cores = number(words(line).next()?, MAX_CORES)?;
    u32::try_from(cores).ok().filter(|c| *c > 0)
}

/// `PRETTY_NAME=...` of os-release, read as text and never run, or `uname -sr`.
fn os(lines: &[&[u8]]) -> Option<String> {
    let line = lines.last()?;
    let name = match line.strip_prefix(b"PRETTY_NAME=") {
        Some(value) => unquote(value),
        None => line.to_vec(),
    };
    Some(printable(&name, OS_NAME)).filter(|name| !name.is_empty())
}

fn unquote(value: &[u8]) -> Vec<u8> {
    let quoted = |mark: u8| value.strip_prefix(&[mark])?.strip_suffix(&[mark]);
    if let Some(inner) = quoted(b'\'') {
        return inner.to_vec();
    }
    let inner = quoted(b'"').unwrap_or(value);
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match bytes.peek() {
            Some(&next @ (b'\\' | b'"' | b'$' | b'`')) if byte == b'\\' => {
                out.push(next);
                bytes.next();
            }
            _ => out.push(byte),
        }
    }
    out
}

/// The last line of `df -kP /`, read from the right: a device name may hold
/// spaces. `used` is what an ordinary user can no longer write, so reserved
/// blocks count as used and a disk that `df` calls full reads as full.
fn disk(lines: &[&[u8]]) -> Option<Usage> {
    let mut words = words(lines.last()?).collect::<Vec<_>>().into_iter().rev();
    if words.next()? != b"/" || !words.next()?.ends_with(b"%") {
        return None;
    }
    // BSD `df` shows less than nothing once root has used reserved blocks.
    let available = words.next()?;
    let available = match available.strip_prefix(b"-") {
        Some(below) => number(below, MAX_NUMBER / 1024).map(|_| 0)?,
        None => number(available, MAX_NUMBER / 1024)?,
    };
    let mut kib = || number(words.next()?, MAX_NUMBER / 1024);
    // The used column only has to be a number: it proves the row's shape.
    let (_used, total) = (kib()?, kib()?);
    (total > 0).then_some(Usage {
        used: Some(total.saturating_sub(available) * 1024),
        total: total * 1024,
    })
}

/// Name, then received and sent bytes, of each line of `/proc/net/dev`.
fn interface(line: &[u8]) -> Option<(&[u8], (u64, u64))> {
    let colon = line.iter().position(|b| *b == b':')?;
    let (name, counters) = line.split_at_checked(colon)?;
    let name = name.trim_ascii();
    if name.is_empty() || name.len() > 32 || name == b"lo" {
        return None;
    }
    let mut counters = words(counters.strip_prefix(b":")?);
    let received = number(counters.next()?, u64::MAX)?;
    let sent = number(counters.nth(7)?, u64::MAX)?;
    Some((name, (received, sent)))
}

/// Against the previous sample. An interface seen only once does not count,
/// and one counter that went backwards gives no rates at all.
fn network(lines: &[&[u8]], state: &mut State, now: Instant) -> Option<Rates> {
    let interfaces: BTreeMap<_, _> = lines
        .iter()
        .filter_map(|line| interface(line))
        .take(MAX_INTERFACES)
        .map(|(name, counters)| (name.to_vec(), counters))
        .collect();
    if interfaces.is_empty() {
        return None;
    }
    let before = state.traffic.replace(Traffic {
        at: now,
        interfaces: interfaces.clone(),
    })?;
    let seconds = now.checked_duration_since(before.at)?.as_secs_f64();
    if seconds < 0.1 {
        return None;
    }
    let (mut received, mut sent, mut common) = (0u64, 0u64, false);
    for (name, (rx, tx)) in &interfaces {
        if let Some((old_rx, old_tx)) = before.interfaces.get(name) {
            received = received.checked_add(rx.checked_sub(*old_rx)?)?;
            sent = sent.checked_add(tx.checked_sub(*old_tx)?)?;
            common = true;
        }
    }
    let rate = |bytes: u64| ((bytes as f64 / seconds) as u64).min(MAX_NUMBER);
    common.then(|| Rates {
        received: rate(received),
        sent: rate(sent),
    })
}

#[cfg(test)]
mod tests;
