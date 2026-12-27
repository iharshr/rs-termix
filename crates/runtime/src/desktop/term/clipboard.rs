//! The clipboard and, on Linux, the primary selection, on one thread because
//! reading waits for another program.
//! On Wayland it uses the window's own connection, else `arboard`. Tests keep
//! the content in memory and never reach the machine's.
use std::{
    sync::{Mutex, PoisonError, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// Which of the two. Only Linux has a primary selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Target {
    Clipboard,
    Primary,
}

enum Request {
    Get(Target, oneshot::Sender<Option<String>>),
    Set(Target, String, oneshot::Sender<bool>),
}

struct Worker {
    requests: mpsc::Sender<Request>,
    thread: JoinHandle<()>,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

/// The address of the window's Wayland display, if it has one.
pub(super) type Display = Option<usize>;

#[cfg(all(target_os = "linux", not(test)))]
pub(in super::super) fn display(window: &slint::Window) -> Display {
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle},
    };
    window
        .with_winit_window(|window| match window.display_handle().map(|h| h.as_raw()) {
            Ok(RawDisplayHandle::Wayland(handle)) => Some(handle.display.as_ptr() as usize),
            _ => None,
        })
        .flatten()
}

#[cfg(any(not(target_os = "linux"), test))]
pub(in super::super) fn display(_window: &slint::Window) -> Display {
    None
}

fn send(display: Display, request: Request) {
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    if worker.is_none() {
        let (requests, received) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || run(display, received));
        if let Ok(thread) = thread {
            *worker = Some(Worker { requests, thread });
        }
    }
    // A request that cannot be sent drops its reply, which the caller sees.
    if let Some(worker) = worker.as_ref() {
        let _ = worker.requests.send(request);
    }
}

pub(in super::super) fn get(display: Display, target: Target) -> oneshot::Receiver<Option<String>> {
    let (reply, text) = oneshot::channel();
    send(display, Request::Get(target, reply));
    text
}

pub(super) fn set(display: Display, target: Target, text: String) -> oneshot::Receiver<bool> {
    let (reply, done) = oneshot::channel();
    send(display, Request::Set(target, text, reply));
    done
}

/// Before the window goes: the Wayland clipboard holds its display.
pub(super) fn shutdown() {
    let worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some(Worker { requests, thread }) = worker else {
        return;
    };
    drop(requests);
    let until = Instant::now() + Duration::from_secs(1);
    while !thread.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn run(display: Display, requests: mpsc::Receiver<Request>) {
    let mut backend = Backend::new(display);
    for request in requests {
        match request {
            Request::Get(target, reply) => {
                let _ = reply.send(backend.get(target));
            }
            Request::Set(target, text, reply) => {
                let _ = reply.send(backend.set(target, text));
            }
        }
    }
}

#[cfg(not(test))]
struct Backend {
    #[cfg(target_os = "linux")]
    wayland: Option<smithay_clipboard::Clipboard>,
    other: Option<arboard::Clipboard>,
}

#[cfg(not(test))]
impl Backend {
    fn new(display: Display) -> Self {
        #[cfg(target_os = "linux")]
        let wayland = display.map(|address| {
            // SAFETY: the address is the `wl_display` of the window, which
            // lives until the event loop ends. `shutdown` drops this clipboard
            // before that.
            unsafe { smithay_clipboard::Clipboard::new(address as *mut std::ffi::c_void) }
        });
        #[cfg(not(target_os = "linux"))]
        let _ = display;
        Self {
            #[cfg(target_os = "linux")]
            wayland,
            other: None,
        }
    }

    fn arboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.other.is_none() {
            self.other = arboard::Clipboard::new().ok();
        }
        self.other.as_mut()
    }

    fn get(&mut self, target: Target) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            use arboard::{GetExtLinux, LinuxClipboardKind};
            if let Some(wayland) = &self.wayland {
                return match target {
                    Target::Clipboard => wayland.load().ok(),
                    Target::Primary => wayland.load_primary().ok(),
                };
            }
            let kind = match target {
                Target::Clipboard => LinuxClipboardKind::Clipboard,
                Target::Primary => LinuxClipboardKind::Primary,
            };
            self.arboard()?.get().clipboard(kind).text().ok()
        }
        #[cfg(not(target_os = "linux"))]
        match target {
            Target::Clipboard => self.arboard()?.get_text().ok(),
            Target::Primary => None,
        }
    }

    fn set(&mut self, target: Target, text: String) -> bool {
        #[cfg(target_os = "linux")]
        {
            use arboard::{LinuxClipboardKind, SetExtLinux};
            if let Some(wayland) = &self.wayland {
                match target {
                    Target::Clipboard => wayland.store(text),
                    Target::Primary => wayland.store_primary(text),
                }
                return true;
            }
            let kind = match target {
                Target::Clipboard => LinuxClipboardKind::Clipboard,
                Target::Primary => LinuxClipboardKind::Primary,
            };
            self.arboard()
                .is_some_and(|c| c.set().clipboard(kind).text(text).is_ok())
        }
        #[cfg(not(target_os = "linux"))]
        match target {
            Target::Clipboard => self.arboard().is_some_and(|c| c.set_text(text).is_ok()),
            Target::Primary => false,
        }
    }
}

/// What the tests see instead of the machine's clipboard.
#[cfg(test)]
pub(in super::super) static FAKE: Mutex<[String; 2]> = Mutex::new([String::new(), String::new()]);

#[cfg(test)]
struct Backend;

#[cfg(test)]
impl Backend {
    fn new(_display: Display) -> Self {
        Self
    }

    fn get(&mut self, target: Target) -> Option<String> {
        let fake = FAKE.lock().unwrap_or_else(PoisonError::into_inner);
        let text = fake[target as usize].clone();
        (!text.is_empty()).then_some(text)
    }

    fn set(&mut self, target: Target, text: String) -> bool {
        FAKE.lock().unwrap_or_else(PoisonError::into_inner)[target as usize] = text;
        true
    }
}
