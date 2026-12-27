//! Pasting: what is sent, when the user is asked first, and the sending of a
//! large paste in pieces.
use rs_termix_term::Modes;
use std::{
    future::Future,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;

/// The largest paste.
pub(super) const MAX: usize = 4 * 1024 * 1024;
/// From this size on a paste is sent from a task, with its progress shown.
pub(super) const LARGE: usize = 32 * 1024;
/// Small, so that the session's input queue (256 pieces) holds little of a
/// paste: the rest waits for the remote side, where Cancel still reaches it.
const PIECE: usize = 1024;
const PREVIEW_LINES: usize = 5;
const PREVIEW_WIDTH: usize = 80;

/// Stops a paste, also while it waits for room.
#[derive(Default)]
pub(super) struct Cancel {
    set: AtomicBool,
    wake: Notify,
}

impl Cancel {
    pub(super) fn cancel(&self) {
        self.set.store(true, Ordering::Release);
        // Kept for a wait that starts later.
        self.wake.notify_one();
    }

    pub(super) fn cancelled(&self) -> bool {
        self.set.load(Ordering::Acquire)
    }

    async fn wait(&self) {
        while !self.cancelled() {
            self.wake.notified().await;
        }
    }
}

/// The bytes of a paste. The brackets are apart, so that a paste that is
/// cancelled still closes the one it opened.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Parts {
    open: Vec<u8>,
    body: Vec<u8>,
    close: Vec<u8>,
}

impl Parts {
    pub(super) fn new(text: &str, modes: Modes) -> Self {
        let mut body = super::input::paste(text, modes);
        if !modes.contains(Modes::BRACKETED_PASTE) {
            return Self {
                body,
                ..Self::default()
            };
        }
        let close = body.split_off(body.len() - b"\x1b[201~".len());
        let open = body.drain(..b"\x1b[200~".len()).collect();
        Self { open, body, close }
    }

    pub(super) fn len(&self) -> usize {
        self.open.len() + self.body.len() + self.close.len()
    }

    /// Bytes of the text itself, which the progress counts.
    pub(super) fn body_len(&self) -> usize {
        self.body.len()
    }

    pub(super) fn into_bytes(self) -> Vec<u8> {
        [self.open, self.body, self.close].concat()
    }
}

/// How many lines a paste has, if the user should be asked: more than one line
/// runs as more than one command unless the program takes a paste as one piece.
pub(super) fn asks(text: &str, modes: Modes) -> Option<usize> {
    let lines = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines = lines.lines().count();
    (lines > 1 && !modes.contains(Modes::BRACKETED_PASTE)).then_some(lines)
}

/// The first lines, as they will be sent.
pub(super) fn preview(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = text
        .lines()
        .take(PREVIEW_LINES)
        .map(|line| {
            let mut shown: String = line
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .take(PREVIEW_WIDTH + 1)
                .collect();
            if shown.chars().count() > PREVIEW_WIDTH {
                shown.pop();
                shown.push('…');
            }
            shown
        })
        .collect();
    if text.lines().count() > PREVIEW_LINES {
        lines.push("…".into());
    }
    lines
}

/// Sends a paste in order, a piece at a time, so that a full queue makes it
/// wait. `sent` counts bytes of the text. False once nothing more can be sent.
pub(super) async fn pump<F, Fut>(
    parts: Parts,
    write: F,
    cancel: &Cancel,
    sent: &AtomicUsize,
) -> bool
where
    F: Fn(Vec<u8>) -> Fut,
    Fut: Future<Output = bool>,
{
    if !parts.open.is_empty() && !write(parts.open).await {
        return false;
    }
    for piece in parts.body.chunks(PIECE) {
        if cancel.cancelled() {
            break;
        }
        // A piece that still waits for room is not sent at all.
        tokio::select! {
            biased;
            written = write(piece.to_vec()) => if !written {
                return false;
            },
            () = cancel.wait() => break,
        }
        sent.fetch_add(piece.len(), Ordering::Release);
    }
    parts.close.is_empty() || write(parts.close).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_lines_that_would_run_are_asked_about() {
        let plain = Modes::empty();
        assert_eq!(asks("one", plain), None);
        assert_eq!(asks("one\r\n", plain), None);
        assert_eq!(asks("one\ntwo\n", plain), Some(2));
        assert_eq!(asks("one\rtwo\rthree", plain), Some(3));
        assert_eq!(asks("one\ntwo", Modes::BRACKETED_PASTE), None);
        let long = "x".repeat(100) + "\n2\n3\n4\n5\n6";
        let shown = preview(&long);
        assert_eq!(shown.len(), 6);
        assert!(shown[0].ends_with('…') && shown[0].chars().count() == PREVIEW_WIDTH + 1);
    }

    #[tokio::test]
    async fn a_cancelled_paste_closes_its_bracket() {
        let text = "a".repeat(3 * PIECE);
        let parts = Parts::new(&text, Modes::BRACKETED_PASTE);
        assert_eq!(parts.body_len(), text.len());
        assert_eq!(parts.len(), text.len() + 12);
        let cancel = Cancel::default();
        let sent = AtomicUsize::new(0);
        let written = Mutex::new(Vec::new());
        let write = |piece: Vec<u8>| {
            let mut written = written.lock().unwrap();
            written.extend(piece);
            // Cancelled while the first piece of the text is sent.
            if written.len() > PIECE {
                cancel.cancel();
            }
            std::future::ready(true)
        };
        assert!(pump(parts, write, &cancel, &sent).await);
        let written = written.into_inner().unwrap();
        assert!(written.starts_with(b"\x1b[200~a") && written.ends_with(b"a\x1b[201~"));
        assert_eq!(written.len(), PIECE + 12);
        assert_eq!(sent.load(Ordering::Acquire), PIECE);
    }

    #[tokio::test]
    async fn a_paste_waits_for_the_far_end_and_can_be_cancelled_meanwhile() {
        // As many pieces as the input queue of a session holds.
        let (input, mut far) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
        let parts = Parts::new(&"a".repeat(3_000_000), Modes::BRACKETED_PASTE);
        let total = parts.body_len();
        let cancel = Arc::new(Cancel::default());
        let sent = Arc::new(AtomicUsize::new(0));
        let job = tokio::spawn({
            let (cancel, sent) = (cancel.clone(), sent.clone());
            async move {
                let write = |piece| {
                    let input = input.clone();
                    async move { input.send(piece).await.is_ok() }
                };
                pump(parts, write, &cancel, &sent).await
            }
        });
        // Nothing is read: it stops with most of the paste still in hand.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!job.is_finished());
        assert!(sent.load(Ordering::Acquire) < total / 10);
        cancel.cancel();
        let mut got = Vec::new();
        while let Some(piece) = far.recv().await {
            got.extend(piece);
        }
        assert!(job.await.unwrap());
        assert!(got.starts_with(b"\x1b[200~a") && got.ends_with(b"a\x1b[201~"));
        assert!(got.len() <= 257 * PIECE + 12, "{}", got.len());
    }
}
