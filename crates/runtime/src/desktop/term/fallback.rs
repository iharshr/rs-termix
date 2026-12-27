//! The one font thread that all terminals share. It reads font files, so no
//! terminal waits for it: a row is drawn with an empty cell and again when the
//! face arrives.
use rs_termix_term::{Face, Finder};
use std::sync::{LazyLock, mpsc};
use tokio::sync::mpsc::UnboundedSender;

/// A character and the face that draws it, if there is one.
pub(super) type Answer = Vec<(char, Option<Face>)>;

struct Ask {
    chars: Vec<char>,
    reply: UnboundedSender<Answer>,
}

/// Asks the font thread. It ends when every copy is gone.
#[derive(Clone)]
pub(super) struct Fallback(mpsc::Sender<Ask>);

impl Fallback {
    /// Without a thread every character that the bundled face lacks stays a
    /// hollow box.
    pub(super) fn spawn(finder: impl FnOnce() -> Finder + Send + 'static) -> Self {
        let (sender, asks) = mpsc::channel::<Ask>();
        let _ = std::thread::Builder::new()
            .name("fonts".into())
            .spawn(move || {
                let mut finder = finder();
                for ask in asks {
                    let found = ask.chars.iter().map(|&c| (c, finder.find(c))).collect();
                    let _ = ask.reply.send(found);
                }
            });
        Self(sender)
    }

    /// The fonts of the system, listed at the first question. A test must not
    /// depend on what the machine has, so there it finds nothing.
    pub(super) fn system() -> Self {
        static SYSTEM: LazyLock<Fallback> = LazyLock::new(|| {
            #[cfg(not(test))]
            let finder = Finder::system;
            #[cfg(test)]
            let finder = || Finder::only(Vec::new());
            Fallback::spawn(finder)
        });
        SYSTEM.clone()
    }

    /// False if the thread is gone, and no answer will come.
    pub(super) fn ask(&self, chars: Vec<char>, reply: UnboundedSender<Answer>) -> bool {
        self.0.send(Ask { chars, reply }).is_ok()
    }
}
