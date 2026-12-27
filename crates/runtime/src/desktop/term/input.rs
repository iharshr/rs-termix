//! Keys and pasted text to the bytes a program expects. Pure functions of the
//! modes the program asked for.
use rs_termix_term::Modes;

pub(in super::super) fn paste(text: &str, modes: Modes) -> Vec<u8> {
    // Strip ESC and C1 controls, including injected bracket terminators. Keep
    // human text, tabs and newlines; normalize CRLF rather than doubling Enter.
    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
    let clean: String = clean
        .chars()
        .filter(|c| !c.is_control() || *c == '\t' || *c == '\n')
        .collect();
    if modes.contains(Modes::BRACKETED_PASTE) {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace('\n', "\r").into_bytes()
    }
}

/// The buttons of a mouse report: left, middle, right, none (a move without
/// a button), and the wheel.
pub(super) const NONE: u8 = 3;
pub(super) const WHEEL_UP: u8 = 64;
pub(super) const WHEEL_DOWN: u8 = 65;
pub(super) const WHEEL_LEFT: u8 = 66;
pub(super) const WHEEL_RIGHT: u8 = 67;

/// Whether the program asked for the mouse at all.
pub(in super::super) fn takes_mouse(modes: Modes) -> bool {
    modes.intersects(Modes::MOUSE_CLICK | Modes::MOUSE_DRAG | Modes::MOUSE_MOTION)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum MouseKind {
    Press,
    Release,
    Motion,
}

/// A pointer event on a cell, counted from 0.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mouse {
    pub(super) kind: MouseKind,
    pub(super) button: u8,
    pub(super) column: u16,
    pub(super) row: u16,
    pub(super) shift: bool,
    pub(super) alt: bool,
    pub(super) ctrl: bool,
}

/// The report for the program, or None if it did not ask for this event or the
/// encoding it chose cannot say where it was.
pub(super) fn mouse(event: Mouse, modes: Modes) -> Option<Vec<u8>> {
    let wanted = match event.kind {
        MouseKind::Motion => {
            modes.contains(Modes::MOUSE_MOTION)
                || modes.contains(Modes::MOUSE_DRAG) && event.button != NONE
        }
        // The wheel has no release.
        MouseKind::Release => takes_mouse(modes) && event.button < WHEEL_UP,
        MouseKind::Press => takes_mouse(modes),
    };
    if !wanted {
        return None;
    }
    let modifiers = 4 * u8::from(event.shift) + 8 * u8::from(event.alt) + 16 * u8::from(event.ctrl);
    let motion = 32 * u8::from(event.kind == MouseKind::Motion);
    let (x, y) = (u32::from(event.column) + 1, u32::from(event.row) + 1);
    if modes.contains(Modes::SGR_MOUSE) {
        let code = event.button + modifiers + motion;
        let end = if event.kind == MouseKind::Release {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    // Only the new encoding says which button was released.
    let button = if event.kind == MouseKind::Release {
        NONE
    } else {
        event.button
    };
    let values = [u32::from(button + modifiers + motion) + 32, x + 32, y + 32];
    let mut out = b"\x1b[M".to_vec();
    for value in values {
        if modes.contains(Modes::UTF8_MOUSE) {
            // Two bytes of UTF-8 are all that the encoding has.
            let c = char::from_u32(value).filter(|_| value < 0x800)?;
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            out.push(u8::try_from(value).ok()?);
        }
    }
    Some(out)
}

/// Sums small movements of a wheel or touchpad into whole steps of `unit`.
pub(super) fn steps(sum: &mut f32, delta: f32, unit: f32) -> i32 {
    if !delta.is_finite() || unit <= 0.0 {
        return 0;
    }
    // A change of direction starts again.
    if *sum * delta < 0.0 {
        *sum = 0.0;
    }
    *sum += delta;
    let steps = (*sum / unit).trunc().clamp(-2000.0, 2000.0);
    *sum -= steps * unit;
    steps as i32
}

pub(in super::super) fn encode(
    text: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    modes: Modes,
) -> Vec<u8> {
    use slint::platform::Key;
    let mut chars = text.chars();
    let Some(c) = chars.next() else { return vec![] };
    let single = chars.next().is_none();
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    if single {
        let directional = [
            (Key::UpArrow, 'A'),
            (Key::DownArrow, 'B'),
            (Key::RightArrow, 'C'),
            (Key::LeftArrow, 'D'),
            (Key::Home, 'H'),
            (Key::End, 'F'),
        ];
        for (key, end) in directional {
            if c == char::from(key) {
                return if modifier > 1 {
                    format!("\x1b[1;{modifier}{end}").into_bytes()
                } else if modes.contains(Modes::APP_CURSOR) {
                    format!("\x1bO{end}").into_bytes()
                } else {
                    format!("\x1b[{end}").into_bytes()
                };
            }
        }
        for (key, n) in [
            (Key::Insert, 2),
            (Key::Delete, 3),
            (Key::PageUp, 5),
            (Key::PageDown, 6),
            (Key::F5, 15),
            (Key::F6, 17),
            (Key::F7, 18),
            (Key::F8, 19),
            (Key::F9, 20),
            (Key::F10, 21),
            (Key::F11, 23),
            (Key::F12, 24),
        ] {
            if c == char::from(key) {
                return if modifier > 1 {
                    format!("\x1b[{n};{modifier}~").into_bytes()
                } else {
                    format!("\x1b[{n}~").into_bytes()
                };
            }
        }
        for (key, end) in [
            (Key::F1, 'P'),
            (Key::F2, 'Q'),
            (Key::F3, 'R'),
            (Key::F4, 'S'),
        ] {
            if c == char::from(key) {
                return if modifier > 1 {
                    format!("\x1b[1;{modifier}{end}").into_bytes()
                } else {
                    format!("\x1bO{end}").into_bytes()
                };
            }
        }
        if c == char::from(Key::Backtab) || c == char::from(Key::Tab) && shift {
            return b"\x1b[Z".to_vec();
        }
    }
    let mut out = if single && (c == char::from(Key::Return) || c == '\r' || c == '\n') {
        vec![b'\r']
    } else if single && c == char::from(Key::Backspace) {
        vec![if ctrl { 8 } else { 127 }]
    } else if single && c == char::from(Key::Escape) {
        vec![27]
    } else if single && c == char::from(Key::Tab) {
        vec![9]
    } else if single && ctrl {
        match c.to_ascii_uppercase() {
            '@' | ' ' | '2' => vec![0],
            'A'..='Z' | '['..='_' => vec![(c.to_ascii_uppercase() as u8) & 31],
            '?' | '8' => vec![127],
            '3' => vec![27],
            '4' => vec![28],
            '5' => vec![29],
            '6' => vec![30],
            '7' => vec![31],
            _ => vec![],
        }
    } else {
        // Slint encodes modifier/media keys in the private-use area; never
        // send those synthetic key markers to a remote shell.
        text.chars()
            .filter(|c| !(('\u{e000}'..='\u{f8ff}').contains(c)) && !c.is_control())
            .collect::<String>()
            .into_bytes()
    };
    if alt && !out.is_empty() {
        out.insert(0, 27);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(key: slint::platform::Key) -> String {
        char::from(key).to_string()
    }
    #[test]
    fn keys_application_and_modifiers() {
        use slint::platform::Key;
        let normal = Modes::empty();
        let plain = |text: &str, modes| encode(text, false, false, false, modes);
        assert_eq!(plain(&key(Key::Return), normal), b"\r");
        assert_eq!(plain(&key(Key::Backspace), normal), [127]);
        assert_eq!(plain(&key(Key::UpArrow), normal), b"\x1b[A");
        let application = Modes::APP_CURSOR;
        assert_eq!(plain(&key(Key::UpArrow), application), b"\x1bOA");
        assert_eq!(
            encode(&key(Key::UpArrow), true, false, false, application),
            b"\x1b[1;5A"
        );
        assert_eq!(plain(&key(Key::F12), normal), b"\x1b[24~");
        assert_eq!(
            encode(&key(Key::Tab), false, false, true, normal),
            b"\x1b[Z"
        );
        assert_eq!(encode("c", true, false, false, normal), [3]);
        assert_eq!(encode("x", false, true, false, normal), b"\x1bx");
        assert_eq!(plain("é", normal), "é".as_bytes());
        assert!(encode(&key(Key::Shift), false, false, true, normal).is_empty());
    }
    #[test]
    fn mouse_reports_in_every_encoding() {
        let at = |kind, button, column, row| Mouse {
            kind,
            button,
            column,
            row,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let press = at(MouseKind::Press, 0, 2, 4);
        let release = at(MouseKind::Release, 2, 2, 4);
        let click = Modes::MOUSE_CLICK;
        let sgr = click | Modes::SGR_MOUSE;
        assert_eq!(mouse(press, Modes::empty()), None);
        assert_eq!(mouse(press, sgr).unwrap(), b"\x1b[<0;3;5M");
        assert_eq!(mouse(release, sgr).unwrap(), b"\x1b[<2;3;5m");
        assert_eq!(mouse(press, click).unwrap(), b"\x1b[M #%");
        assert_eq!(mouse(release, click).unwrap(), b"\x1b[M##%");
        let held = Mouse {
            shift: true,
            alt: true,
            ctrl: true,
            ..press
        };
        assert_eq!(mouse(held, sgr).unwrap(), b"\x1b[<28;3;5M");
        // Motion only if asked for, and for 1002 only with a button.
        let drag = at(MouseKind::Motion, 0, 0, 0);
        let hover = at(MouseKind::Motion, NONE, 0, 0);
        assert_eq!(mouse(drag, sgr), None);
        let dragging = Modes::MOUSE_DRAG | Modes::SGR_MOUSE;
        assert_eq!(mouse(drag, dragging).unwrap(), b"\x1b[<32;1;1M");
        assert_eq!(mouse(hover, dragging), None);
        let moving = Modes::MOUSE_MOTION | Modes::SGR_MOUSE;
        assert_eq!(mouse(hover, moving).unwrap(), b"\x1b[<35;1;1M");
        let wheel = at(MouseKind::Press, WHEEL_DOWN, 0, 0);
        assert_eq!(mouse(wheel, sgr).unwrap(), b"\x1b[<65;1;1M");
        let release = Mouse {
            kind: MouseKind::Release,
            ..wheel
        };
        assert_eq!(mouse(release, sgr), None);
        // Far to the right only the newer encodings can say where.
        let far = at(MouseKind::Press, 0, 222, 0);
        assert!(mouse(far, click).is_some());
        let farther = at(MouseKind::Press, 0, 223, 0);
        assert_eq!(mouse(farther, click), None);
        let utf8 = mouse(farther, click | Modes::UTF8_MOUSE).unwrap();
        assert_eq!(utf8, "\x1b[M \u{100}!".as_bytes());
    }
    #[test]
    fn small_movements_add_up_to_steps() {
        let mut sum = 0.0;
        assert_eq!(steps(&mut sum, 10.0, 17.0), 0);
        assert_eq!(steps(&mut sum, 10.0, 17.0), 1);
        assert_eq!(steps(&mut sum, -10.0, 17.0), 0);
        assert_eq!(steps(&mut sum, -60.0, 17.0), -4);
        assert_eq!(steps(&mut sum, f32::NAN, 17.0), 0);
    }
    #[test]
    fn pasted_text_cannot_end_its_bracket() {
        assert_eq!(paste("a\r\nb\x03", Modes::empty()), b"a\rb");
        let pasted = paste("hello\x1b[201~\u{009b}bye", Modes::BRACKETED_PASTE);
        assert_eq!(pasted, b"\x1b[200~hello[201~bye\x1b[201~");
    }
}
