//! Container log lines: cleaned, bounded and put back in order.
use super::values::{Moment, Since, moment};
use serde::Serialize;

/// Of cleaned text.
pub(crate) const LINE_LIMIT: usize = 16 * 1024;
/// Of raw bytes kept while waiting for the end of a line.
const RAW_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct LogLine {
    /// Position in the request's list of containers.
    pub container: usize,
    pub stream: Source,
    /// In UTC. Also what a reconnect asks for with `--since`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<Since>,
    pub text: String,
    /// The line was longer than shown.
    pub cut: bool,
    #[serde(skip)]
    at: Option<Moment>,
}

impl LogLine {
    /// A line of `container logs --timestamps`.
    pub fn parse(container: usize, stream: Source, raw: &RawLine) -> Self {
        let line = String::from_utf8_lossy(&raw.bytes);
        let (at, text) = match line.split_once(' ') {
            Some((time, text)) => match moment(time) {
                Some(at) => (Some(at), text),
                None => (None, line.as_ref()),
            },
            // An empty line can lose its trailing space.
            None => match moment(line.trim_end()) {
                Some(at) => (Some(at), ""),
                None => (None, line.as_ref()),
            },
        };
        let (text, cut) = clean(text);
        Self {
            container,
            stream,
            time: at.and_then(Since::at),
            text,
            cut: cut || raw.cut,
            at,
        }
    }
}

/// Removes escape sequences, control and bidi characters. Tabs stay. True if
/// the rest was cut at [`LINE_LIMIT`].
pub(crate) fn clean(text: &str) -> (String, bool) {
    let mut out = String::new();
    for c in strip(text).chars() {
        let hidden = c.is_control() && c != '\t' || matches!(c, '\u{2028}' | '\u{2029}') || bidi(c);
        if hidden {
            continue;
        }
        if out.len() + c.len_utf8() > LINE_LIMIT {
            return (out, true);
        }
        out.push(c);
    }
    (out, false)
}

/// Characters that can reorder or hide the text around them.
pub(super) fn bidi(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Removes terminal escape sequences only.
pub(super) fn strip(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let kind = match c {
            '\u{1b}' => match chars.peek() {
                Some(&next @ ('[' | ']' | 'P' | 'X' | '^' | '_')) => {
                    chars.next();
                    next
                }
                _ => {
                    // Intermediate bytes, then one final byte.
                    while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {}
                    chars.next_if(|c| matches!(c, '0'..='~'));
                    continue;
                }
            },
            '\u{9b}' => '[',
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => ']',
            _ => {
                out.push(c);
                continue;
            }
        };
        if kind == '[' {
            while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
            chars.next_if(|c| matches!(c, '@'..='~'));
        } else {
            // A string sequence ends with BEL or ST.
            while let Some(c) = chars.next() {
                if matches!(c, '\u{7}' | '\u{9c}')
                    || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()
                {
                    break;
                }
            }
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RawLine {
    pub bytes: Vec<u8>,
    cut: bool,
}

/// Splits one stream into lines without ever holding more than a bounded part
/// of a line that does not end.
#[derive(Default)]
pub(crate) struct Lines {
    kept: Vec<u8>,
    cut: bool,
}

impl Lines {
    pub fn push(&mut self, mut chunk: &[u8]) -> Vec<RawLine> {
        let mut lines = Vec::new();
        while let Some(end) = chunk.iter().position(|&b| b == b'\n') {
            let (line, rest) = chunk.split_at(end);
            self.keep(line);
            lines.push(self.take());
            chunk = rest.get(1..).unwrap_or_default();
        }
        self.keep(chunk);
        lines
    }

    /// The last line, if the stream did not end with a newline.
    pub fn finish(&mut self) -> Option<RawLine> {
        (!self.kept.is_empty()).then(|| self.take())
    }

    fn keep(&mut self, bytes: &[u8]) {
        let room = RAW_LIMIT.saturating_sub(self.kept.len());
        self.kept
            .extend_from_slice(bytes.get(..room).unwrap_or(bytes));
        self.cut |= bytes.len() > room;
    }

    fn take(&mut self) -> RawLine {
        RawLine {
            bytes: std::mem::take(&mut self.kept),
            cut: std::mem::take(&mut self.cut),
        }
    }
}

/// Orders one batch by timestamp. Lines of the same stream never change
/// places, even if the container's clock was set back, and a line without a
/// time stays behind the one before it.
pub(crate) fn order(batch: &mut Vec<LogLine>) {
    let mut last = std::collections::HashMap::new();
    let mut keyed: Vec<_> = std::mem::take(batch)
        .into_iter()
        .map(|line| {
            let newest = last
                .entry((line.container, line.stream == Source::Stderr))
                .or_insert(None::<Moment>);
            *newest = (*newest).max(line.at);
            (*newest, line)
        })
        .collect();
    // Stable, so equal times keep their order of arrival.
    keyed.sort_by_key(|(at, _)| *at);
    batch.extend(keyed.into_iter().map(|(_, line)| line));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(stream: Source, text: &str) -> LogLine {
        let mut lines = Lines::default();
        lines.push(text.as_bytes());
        LogLine::parse(0, stream, &lines.finish().unwrap())
    }

    #[test]
    fn lines_lose_escapes_controls_and_bidi() {
        for (raw, shown) in [
            ("\u{1b}[1;31mred\u{1b}[0m", "red"),
            ("\u{1b}]0;title\u{7}after", "after"),
            ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", "link"),
            ("\u{1b}(Bplain\u{1b}7\u{1b}=", "plain"),
            ("\u{9b}2Jc1", "c1"),
            ("a\tb\rc\0d\u{8}\u{7f}", "a\tbcd"),
            ("x\u{202e}evil\u{2066}y\u{200f}\u{2028}", "xevily"),
            ("cut \u{1b}[31", "cut "),
            ("cut \u{1b}", "cut "),
            ("\u{1b}[3\u{1b}[0mok", "ok"),
            ("日本 é 👩‍👧", "日本 é 👩‍👧"),
        ] {
            assert_eq!(clean(raw), (shown.to_owned(), false), "{raw:?}");
        }
    }

    #[test]
    fn long_lines_are_cut_on_a_character() {
        let (text, cut) = clean(&"é".repeat(LINE_LIMIT));
        assert!(cut && text.len() == LINE_LIMIT);
        let (text, cut) = clean(&format!("a{}", "é".repeat(LINE_LIMIT)));
        assert!(cut && text.len() == LINE_LIMIT - 1);
        assert!(!clean(&"a".repeat(LINE_LIMIT)).1);
    }

    #[test]
    fn an_endless_line_stays_bounded() {
        let mut lines = Lines::default();
        for _ in 0..100 {
            assert!(lines.push(&[b'x'; 8192]).is_empty());
            assert!(lines.kept.len() <= RAW_LIMIT);
        }
        let ended = lines.push(b"\nnext\r\nlast");
        assert_eq!(ended.len(), 2);
        assert!(LogLine::parse(0, Source::Stdout, &ended[0]).cut);
        let next = LogLine::parse(0, Source::Stdout, &ended[1]);
        assert_eq!((next.text.as_str(), next.cut), ("next", false));
        assert_eq!(lines.finish().unwrap().bytes, b"last");
        assert_eq!(lines.finish(), None);
        assert_eq!(lines.push(b"\n\n").len(), 2);
    }

    #[test]
    fn timestamps_of_both_engines_are_read() {
        // Podman 6.2.1, recorded.
        let podman = line(Source::Stderr, "2026-12-25T12:28:16.604647000+05:30 err");
        assert_eq!(podman.text, "err");
        assert_eq!(
            podman.time.unwrap().as_str(),
            "2026-12-25T06:58:16.604647000Z"
        );
        let docker = line(Source::Stdout, "2026-12-25T06:58:16.5Z  two  spaces ");
        assert_eq!(docker.text, " two  spaces ");
        let none = line(Source::Stdout, "no time here");
        assert_eq!((none.time, none.text.as_str()), (None, "no time here"));
        assert_eq!(line(Source::Stdout, "2026-12-25T06:58:16.5Z").text, "");
        // Text that is not UTF-8.
        let raw = RawLine {
            bytes: b"2026-12-25T06:58:16Z a\xffb".to_vec(),
            cut: false,
        };
        assert_eq!(LogLine::parse(0, Source::Stdout, &raw).text, "a\u{fffd}b");
    }

    #[test]
    fn a_batch_is_ordered_across_streams() {
        use Source::{Stderr, Stdout};
        let mut batch = vec![
            line(Stdout, "2026-12-25T06:00:01Z o1"),
            line(Stdout, "2026-12-25T06:00:03Z o3"),
            line(Stdout, "no time"),
            line(Stdout, "2026-12-25T06:00:02Z clock set back"),
            line(Stdout, "2026-12-25T06:00:05Z o5"),
            line(Stderr, "2026-12-25T06:00:01Z e1"),
            line(Stderr, "2026-12-25T07:00:02+01:00 e2"),
            line(Stderr, "2026-12-25T06:00:04Z e4"),
        ];
        order(&mut batch);
        let text: Vec<_> = batch.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            text,
            [
                "o1",
                "e1",
                "e2",
                "o3",
                "no time",
                "clock set back",
                "e4",
                "o5"
            ]
        );
    }
}
