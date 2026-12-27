//! Finds and checks web addresses. A server controls this text, so an address is
//! either understood completely or refused.
use crate::Link;
use std::ops::Range;

/// Longest address in bytes.
pub(crate) const MAX_ADDRESS: usize = 2_083;

/// Whether an OSC 8 link may be stored at all: a cheap test for the parser.
/// `check` decides before anything is shown or opened.
pub(crate) fn storable(address: &str) -> bool {
    address.len() <= MAX_ADDRESS
        && scheme(address).is_some()
        && !address.chars().any(char::is_control)
}

/// Length of `http://` or `https://` at the start.
fn scheme(address: &str) -> Option<usize> {
    ["https://", "http://"]
        .iter()
        .find(|scheme| {
            address
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        })
        .map(|scheme| scheme.len())
}

/// Characters that change the order of the text around them or are invisible.
pub(crate) fn deceptive(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Checks an address and takes it apart. Call it again directly before opening.
///
/// Refused: other schemes, control characters, white space, backslashes (browsers
/// and other parsers disagree where the host ends), percent signs in the host,
/// and characters that hide or reorder text.
pub fn check(address: &str) -> Option<Link> {
    if address.len() > MAX_ADDRESS
        || address.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || deceptive(c)
                || matches!(c, '\\' | '"' | '<' | '>')
        })
    {
        return None;
    }
    let start = scheme(address)?;
    let rest = &address[start..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // Browsers take the last @ as the end of the user name.
    let (user, place) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };
    let (host, port) = split_port(place)?;
    let host = ascii_host(host)?;
    let mut out = address[..start].to_ascii_lowercase();
    out.push_str(user);
    let host_range = out.len()..out.len() + host.len();
    out.push_str(&host);
    out.push_str(port);
    out.push_str(tail);
    Some(Link {
        address: out,
        host,
        host_range,
        has_user: !user.is_empty(),
        shown: None,
    })
}

fn split_port(place: &str) -> Option<(&str, &str)> {
    let end = if place.starts_with('[') {
        place.find(']')? + 1
    } else {
        place.find(':').unwrap_or(place.len())
    };
    let (host, port) = place.split_at(end);
    let valid = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit())
                && (digits.is_empty() || digits.parse::<u16>().is_ok())
        });
    valid.then_some((host, port))
}

fn ascii_host(host: &str) -> Option<String> {
    if let Some(v6) = host.strip_prefix('[') {
        let v6 = v6.strip_suffix(']')?;
        let address = v6.parse::<std::net::Ipv6Addr>().ok()?;
        return Some(format!("[{address}]"));
    }
    let mut out = String::new();
    // The other three are full stops for browsers as well.
    let host = host.replace(['\u{3002}', '\u{ff0e}', '\u{ff61}'], ".");
    for label in host.strip_suffix('.').unwrap_or(&host).split('.') {
        if label.is_empty() {
            return None;
        }
        if !out.is_empty() {
            out.push('.');
        }
        let start = out.len();
        if label.is_ascii() {
            if !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return None;
            }
            out.push_str(&label.to_ascii_lowercase());
        } else {
            let label: Vec<char> = label.chars().flat_map(char::to_lowercase).collect();
            if label
                .iter()
                .any(|c| c.is_ascii() && !c.is_ascii_alphanumeric() && *c != '-')
            {
                return None;
            }
            out.push_str("xn--");
            punycode(&label, &mut out)?;
        }
        if out.len() - start > 63 {
            return None;
        }
    }
    if host.ends_with('.') {
        out.push('.');
    }
    (out.len() <= 253).then_some(out)
}

/// RFC 3492. Only the encoder: addresses are shown in ASCII, never decoded.
fn punycode(label: &[char], out: &mut String) -> Option<()> {
    const BASE: u32 = 36;
    let digit = |d: u32| {
        char::from(if d < 26 {
            b'a' + d as u8
        } else {
            b'0' + (d - 26) as u8
        })
    };
    let basic = label.iter().filter(|c| c.is_ascii()).count() as u32;
    out.extend(label.iter().filter(|c| c.is_ascii()));
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut done) = (128u32, 0u32, 72u32, basic);
    while done < label.len() as u32 {
        let next = label.iter().map(|c| *c as u32).filter(|c| *c >= n).min()?;
        delta = delta.checked_add((next - n).checked_mul(done + 1)?)?;
        n = next;
        for c in label.iter().map(|c| *c as u32) {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c != n {
                continue;
            }
            let mut q = delta;
            for k in (BASE..).step_by(BASE as usize) {
                let t = k.saturating_sub(bias).clamp(1, 26);
                if q < t {
                    break;
                }
                out.push(digit(t + (q - t) % (BASE - t)));
                q = (q - t) / (BASE - t);
            }
            out.push(digit(q));
            delta = if done == basic {
                delta / 700
            } else {
                delta / 2
            };
            delta += delta / (done + 1);
            let mut k = 0;
            while delta > 455 {
                delta /= BASE - 1;
                k += BASE;
            }
            bias = k + 36 * delta / (delta + 38);
            delta = 0;
            done += 1;
        }
        delta = delta.checked_add(1)?;
        n += 1;
    }
    Some(())
}

/// Ends an address in running text: white space, quotes, frames of full-screen
/// programs and the punctuation of scripts that write without spaces.
fn ends(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || deceptive(c)
        || matches!(c,
            '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^'
            | '«' | '»' | '‘' | '’' | '“' | '”' | '„' | '…'
            | '\u{2500}'..='\u{259f}'
            | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}'
            | '！' | '（' | '）' | '，' | '：' | '；' | '？' | '\u{e000}'..='\u{f8ff}')
}

/// Ranges of addresses in a text, as indexes of `text`.
pub(crate) fn find(text: &[char]) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].iter().position(|c| matches!(c, 'h' | 'H')) {
        let start = at + offset;
        at = start + 1;
        // Letters of scripts that write without spaces may come directly before it.
        if start > 0 && text[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        let head: String = text[start..].iter().take(8).collect();
        let Some(scheme) = scheme(&head) else {
            continue;
        };
        let mut end = start + scheme;
        while end < text.len() && !ends(text[end]) {
            end += 1;
        }
        at = end;
        end = start + trimmed(&text[start..end]);
        if end > start + scheme {
            found.push(start..end);
        }
    }
    found
}

/// Length without punctuation at the end. A closing bracket stays if the address
/// itself opens it.
fn trimmed(address: &[char]) -> usize {
    let mut open = [0i32; 2];
    for c in address {
        match c {
            '(' => open[0] += 1,
            ')' => open[0] -= 1,
            '[' => open[1] += 1,
            ']' => open[1] -= 1,
            _ => {}
        }
    }
    let mut end = address.len();
    while end > 0 {
        let pair = match address[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => {
                end -= 1;
                continue;
            }
            '(' | '[' => {
                open[usize::from(address[end - 1] == '[')] -= 1;
                end -= 1;
                continue;
            }
            ')' => 0,
            ']' => 1,
            _ => break,
        };
        if open[pair] >= 0 {
            break;
        }
        open[pair] += 1;
        end -= 1;
    }
    end
}

/// The part of a visible text that reads like an address other than `link`.
pub(crate) fn different(text: &str, link: &Link) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if let Some(range) = find(&chars).into_iter().next() {
        let shown: String = chars[range].iter().collect();
        let same = check(&shown)
            .is_some_and(|s| s.address.trim_end_matches('/') == link.address.trim_end_matches('/'));
        return (!same).then_some(shown);
    }
    // Without a scheme only the host can be compared.
    let shown = text.trim();
    if shown.contains(char::is_whitespace) {
        return None;
    }
    let host = check(&format!("https://{shown}"))?.host;
    let top = host.rsplit('.').next()?;
    let like_a_host = host.contains('.')
        && (top.starts_with("xn--")
            || (top.len() > 1 && top.bytes().all(|b| b.is_ascii_alphabetic())));
    fn bare(host: &str) -> &str {
        host.strip_prefix("www.").unwrap_or(host)
    }
    (like_a_host && bare(&host) != bare(&link.host)).then(|| shown.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        find(&chars)
            .into_iter()
            .map(|range| chars[range].iter().collect())
            .collect()
    }

    #[test]
    fn finds_addresses_in_text() {
        for (text, expected) in [
            ("see https://a.example/x.", vec!["https://a.example/x"]),
            ("(https://a.example/x)", vec!["https://a.example/x"]),
            ("[link](http://a.example)", vec!["http://a.example"]),
            (
                "https://a.example/Rust_(language)",
                vec!["https://a.example/Rust_(language)"],
            ),
            (
                "(see https://a.example/Rust_(language)).",
                vec!["https://a.example/Rust_(language)"],
            ),
            (
                "<https://a.example/?q=1&b=2>",
                vec!["https://a.example/?q=1&b=2"],
            ),
            ("\"https://a.example/a,b\",", vec!["https://a.example/a,b"]),
            ("'https://a.example/'", vec!["https://a.example/"]),
            ("**https://a.example/**", vec!["https://a.example/"]),
            ("https://a.example/x?!", vec!["https://a.example/x"]),
            ("│https://a.example/x│", vec!["https://a.example/x"]),
            ("访问https://a.example/x", vec!["https://a.example/x"]),
            (
                "见https://a.example/路径。然后",
                vec!["https://a.example/路径"],
            ),
            ("「https://a.example/ü」", vec!["https://a.example/ü"]),
            (
                "HTTPS://A.example/ http://b.example",
                vec!["HTTPS://A.example/", "http://b.example"],
            ),
            (
                "git+https://a.example/r.git",
                vec!["https://a.example/r.git"],
            ),
            ("xhttps://a.example https:// http://.", vec![]),
            (
                "file:///etc/passwd javascript:x me@a.example ftp://a.example",
                vec![],
            ),
            ("https://[::1]:80/x]", vec!["https://[::1]:80/x"]),
        ] {
            assert_eq!(found(text), expected, "{text}");
        }
    }

    #[test]
    fn takes_an_address_apart() {
        let link = check("HTTPS://user:pw@Shop.Example:8443/a?b#c").unwrap();
        assert_eq!(link.address, "https://user:pw@shop.example:8443/a?b#c");
        assert_eq!(link.host, "shop.example");
        assert_eq!(&link.address[link.host_range.clone()], "shop.example");
        assert!(link.has_user);
        let link = check("https://bank.example@evil.example/").unwrap();
        assert_eq!((link.host.as_str(), link.has_user), ("evil.example", true));
        let link = check("https://bank.example@b.example@evil.example/").unwrap();
        assert_eq!((link.host.as_str(), link.has_user), ("evil.example", true));
        let link = check("https://a.example/x@bank.example").unwrap();
        assert_eq!((link.host.as_str(), link.has_user), ("a.example", false));
        assert_eq!(
            check("http://[2001:DB8::1]:80/").unwrap().host,
            "[2001:db8::1]"
        );
    }

    #[test]
    fn foreign_hosts_become_ascii() {
        // Samples of RFC 3492 7.1 and well-known names.
        for (host, ascii) in [
            ("bücher.example", "xn--bcher-kva.example"),
            ("BÜCHER.example", "xn--bcher-kva.example"),
            ("münchen.example", "xn--mnchen-3ya.example"),
            ("例え.テスト", "xn--r8jz45g.xn--zckzah"),
            ("他们为什么不说中文", "xn--ihqwcrb4cv8a8dqg056pqjye"),
            (
                "почемужеонинеговорятпорусски",
                "xn--b1abfaaepdrnnbgefbadotcwatmq2g4l",
            ),
            // The first letter is Cyrillic.
            ("аpple.example", "xn--pple-43d.example"),
            ("a。example", "a.example"),
        ] {
            assert_eq!(
                check(&format!("https://{host}/")).unwrap().host,
                ascii,
                "{host}"
            );
        }
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for address in [
            "",
            "https://",
            "https:///x",
            "https://:80/",
            "https://a..example",
            "https://.example",
            "https://user@/",
            "https://a.example:99999/",
            "https://a.example:8a/",
            "https://a.example\\@evil.example/",
            "https://a%2eexample/",
            "https://a.example/ x",
            "https://a.example/\u{7f}",
            "https://a.example/\u{9b}31m",
            "https://a.example/\u{202e}gpj.exe",
            "https://a.exa\u{ad}mple/",
            "https://[::1",
            "https://[x]/",
            "javascript:alert(1)//https://a.example",
            "file:///etc/passwd",
            "ssh://a.example",
            " https://a.example",
        ] {
            assert_eq!(check(address), None, "{address:?}");
        }
        assert!(check(&format!("https://a.example/{}", "x".repeat(2_065))).is_some());
        assert!(check(&format!("https://a.example/{}", "x".repeat(2_066))).is_none());
        assert!(check(&format!("https://{}.example/", "x".repeat(64))).is_none());
        assert!(check(&format!("https://{}/", "ü".repeat(900))).is_none());
    }

    #[test]
    fn notices_text_that_names_another_address() {
        let link = check("https://evil.example/login").unwrap();
        for (text, shown) in [
            (
                "https://bank.example/login",
                Some("https://bank.example/login"),
            ),
            (
                "https://evil.example/logout",
                Some("https://evil.example/logout"),
            ),
            (
                "Log in at https://bank.example now",
                Some("https://bank.example"),
            ),
            ("bank.example", Some("bank.example")),
            (" www.bank.example/login ", Some("www.bank.example/login")),
            ("https://evil.example/login", None),
            ("https://EVIL.example/login/", None),
            ("www.evil.example", None),
            ("Log in", None),
            ("1.2.3", None),
            ("documentation", None),
        ] {
            assert_eq!(different(text, &link).as_deref(), shown, "{text}");
        }
    }
}
