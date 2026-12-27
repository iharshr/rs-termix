//! One line of `docker stats` per container and sample.
use super::{
    logline::strip,
    values::{ContainerId, number},
};
use serde::{Deserialize, Serialize};

/// For `stats --no-trunc --format`. Podman also needs `--interval 2`.
pub(crate) const STATS: &str = "[{{json .ID}},{{json .CPUPerc}},{{json .MemUsage}},{{json .NetIO}},{{json .BlockIO}},{{json .PIDs}}]";
/// No valid line is longer.
const LINE_LIMIT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct StatsSample {
    pub id: ContainerId,
    /// Percent of one CPU, so it can exceed 100.
    pub cpu: f64,
    pub memory: u64,
    pub limit: u64,
    pub received: u64,
    pub sent: u64,
    pub read: u64,
    pub written: u64,
    pub pids: u64,
}

/// A number, or a number in a string. The engines differ.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Count {
    Number(u64),
    Text(String),
}
impl Count {
    pub(super) fn get(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Text(text) => number(text),
        }
    }
}

/// None for anything but a complete row, such as that of a container that has
/// just stopped.
pub(crate) fn parse(line: &str) -> Option<StatsSample> {
    if line.len() > LINE_LIMIT {
        return None;
    }
    // In stream mode Docker moves the cursor even when it writes to a pipe.
    let line = strip(line);
    type Fields = (String, String, String, String, String, Count);
    let (id, cpu, memory, network, block, pids): Fields = serde_json::from_str(line.trim()).ok()?;
    let (memory, limit) = pair(&memory)?;
    let (received, sent) = pair(&network)?;
    let (read, written) = pair(&block)?;
    Some(StatsSample {
        id: ContainerId::parse(&id).ok()?,
        cpu: decimal(cpu.strip_suffix('%')?)?,
        memory,
        limit,
        received,
        sent,
        read,
        written,
        pids: pids.get()?,
    })
}

fn pair(text: &str) -> Option<(u64, u64)> {
    let (left, right) = text.split_once('/')?;
    Some((bytes(left.trim())?, bytes(right.trim())?))
}

/// Digits with at most one point: no sign, exponent, `inf` or `NaN`.
fn decimal(text: &str) -> Option<f64> {
    let plain = text.len() <= 32
        && text.bytes().any(|b| b.is_ascii_digit())
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    plain.then(|| text.parse().ok()).flatten()
}

/// A size as the CLI prints it: `12kB`, `1.5GiB`, `8.75 MB`.
pub(super) fn bytes(text: &str) -> Option<u64> {
    let at = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (value, unit) = text.split_at(at);
    let scale: u64 = match unit {
        "B" => 1,
        "kB" | "KB" => 1000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        "PB" => 1_000_000_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        "PiB" => 1 << 50,
        _ => return None,
    };
    // The cast saturates.
    Some((decimal(value.trim_end())? * scale as f64).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "a0737fd9c93c29b1112918d1658c05d8deae87dade14b46f1b61cf4655cf4580";

    #[test]
    fn a_podman_line_is_read() {
        // Podman 6.2.1, recorded with the template above.
        let line = format!(r#"["{ID}","0.14%","1.036MB / 67.11MB","0B / 0B","0B / 0B",2]"#);
        let sample = parse(&line).unwrap();
        assert_eq!(sample.id.as_str(), ID);
        assert_eq!((sample.cpu, sample.pids), (0.14, 2));
        assert_eq!((sample.memory, sample.limit), (1_036_000, 67_110_000));
    }

    #[test]
    fn a_docker_line_with_escapes_is_read() {
        // Written by hand, not checked against a real Docker.
        let line = format!(
            "\u{1b}[H[\"{ID}\",\"212.50%\",\"1.5GiB / 15.5GiB\",\"12kB / 1.2MB\",\"0B / 8.19kB\",\"31\"]\u{1b}[K"
        );
        let sample = parse(&line).unwrap();
        assert_eq!(sample.cpu, 212.5);
        assert_eq!(sample.memory, 1_610_612_736);
        assert_eq!((sample.received, sample.sent), (12_000, 1_200_000));
        assert_eq!((sample.read, sample.written), (0, 8190));
        assert_eq!(sample.pids, 31);
        assert!(parse("\u{1b}[J").is_none());
    }

    #[test]
    fn malformed_rows_are_dropped() {
        let row = |id: &str, cpu: &str, memory: &str, pids: &str| {
            parse(&format!(
                r#"["{id}","{cpu}","{memory}","0B / 0B","0B / 0B",{pids}]"#
            ))
        };
        assert!(row(ID, "1%", "1B / 2B", "1").is_some());
        for (id, cpu, memory, pids) in [
            ("--", "--", "-- / --", "\"--\""),
            ("web", "1%", "1B / 2B", "1"),
            (ID, "NaN%", "1B / 2B", "1"),
            (ID, "inf%", "1B / 2B", "1"),
            (ID, "-1%", "1B / 2B", "1"),
            (ID, "1e9%", "1B / 2B", "1"),
            (ID, "1", "1B / 2B", "1"),
            (ID, "1%", "1B", "1"),
            (ID, "1%", "1 / 2", "1"),
            (ID, "1%", "1XB / 2B", "1"),
            (ID, "1%", "1.2.3B / 2B", "1"),
            (ID, "1%", "1B / 2B", "-1"),
            (ID, "1%", "1B / 2B", "null"),
            (ID, "1%", "1B / 2B", "1,2"),
        ] {
            assert!(
                row(id, cpu, memory, pids).is_none(),
                "{cpu} {memory} {pids}"
            );
        }
        assert!(parse("").is_none());
        assert!(parse(&"[".repeat(100_000)).is_none());
        assert_eq!(bytes(&format!("{}PB", "9".repeat(30))), Some(u64::MAX));
        assert_eq!(bytes("8.75 MB"), Some(8_750_000));
        assert_eq!(bytes("é1B"), None);
    }
}
