//! Desktop notifications, best effort. Never contains an address or username.
use crate::network::VpnError;
use std::sync::{
    OnceLock,
    mpsc::{Receiver, SyncSender, sync_channel},
};

const APP: &str = "rs-termix";
/// The installer sets the same one on the Start menu shortcut, which gives the name.
#[cfg(all(feature = "desktop", any(windows, target_os = "macos")))]
const APP_ID: &str = "io.github.rs-termix.desktop";
const TITLE: usize = 100;
const BODY: usize = 400;
const QUEUE: usize = 8;

/// What happened to a VPN. Nothing is said about what the user just clicked.
pub(crate) enum Event<'a> {
    /// Lost, and reconnecting for more than 5 s.
    Lost,
    /// Up again after `Lost` was shown.
    Back,
    /// No further attempt.
    Stopped(&'a VpnError),
    NeedsSignIn,
    /// A question while the window is hidden.
    Question,
}
pub(crate) fn text(name: &str, event: &Event<'_>) -> String {
    match event {
        Event::Lost => format!("{name} was disconnected. Trying to reconnect."),
        Event::Back => format!("{name} is connected again."),
        // The other stops of an automatic attempt have a text of their own.
        Event::NeedsSignIn => format!("{name} needs you to sign in."),
        Event::Question => format!("{name} is waiting for your answer."),
        // This message would quote the server.
        Event::Stopped(VpnError::PromptUnknown(_)) => format!(
            "{name} is disconnected. The VPN server asked something rs-termix does not understand."
        ),
        Event::Stopped(error) => format!("{name} is disconnected. {}", error.message()),
    }
}

/// Never blocks and never fails visibly. If the system does not take them, later ones are
/// dropped.
pub(crate) fn notify(title: &str, body: &str) {
    static WORKER: OnceLock<Option<SyncSender<(String, String)>>> = OnceLock::new();
    if let Some(worker) = WORKER.get_or_init(|| worker(show_all)) {
        post(worker, title, body);
    }
}
fn worker(
    show: impl FnOnce(Receiver<(String, String)>) + Send + 'static,
) -> Option<SyncSender<(String, String)>> {
    let (send, receive) = sync_channel(QUEUE);
    let thread = std::thread::Builder::new().name("notify".into());
    thread.spawn(move || show(receive)).ok().map(|_| send)
}
fn post(worker: &SyncSender<(String, String)>, title: &str, body: &str) {
    let _ = worker.try_send((plain(title, TITLE), plain(body, BODY)));
}
fn plain(text: &str, most: usize) -> String {
    crate::ssh::plain(text).chars().take(most).collect()
}

#[cfg(target_os = "linux")]
fn show_all(messages: Receiver<(String, String)>) {
    let mut daemon = None;
    for (title, body) in messages {
        zbus::block_on(async {
            // A second try with a new connection, because the session bus can restart.
            for _ in 0..2 {
                if daemon.is_none() {
                    daemon = linux::Daemon::open(None).await.ok();
                }
                let Some(open) = &daemon else {
                    return;
                };
                match open.show(&title, &body).await {
                    // The desktop has no notifications.
                    Ok(()) | Err(zbus::Error::MethodError(..)) => return,
                    Err(_) => daemon = None,
                }
            }
        });
    }
}
#[cfg(target_os = "linux")]
mod linux {
    use super::APP;
    use std::{collections::HashMap, time::Duration};
    use zbus::{Connection, connection::Builder, zvariant::Value};

    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";

    pub(super) struct Daemon {
        bus: Connection,
        /// It reads the body as markup.
        markup: bool,
    }
    impl Daemon {
        pub(super) async fn open(address: Option<&str>) -> zbus::Result<Self> {
            let builder = match address {
                Some(address) => Builder::address(address)?,
                None => Builder::session()?,
            };
            let bus = builder
                .method_timeout(Duration::from_secs(5))
                .build()
                .await?;
            let reply = bus
                .call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &())
                .await;
            let markup = reply
                .and_then(|r| r.body().deserialize::<Vec<String>>())
                .is_ok_and(|all| all.iter().any(|c| c == "body-markup"));
            Ok(Self { bus, markup })
        }
        pub(super) async fn show(&self, title: &str, body: &str) -> zbus::Result<()> {
            let body = if self.markup {
                body.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            } else {
                body.to_owned()
            };
            let hints = HashMap::from([("desktop-entry", Value::from(APP))]);
            let actions: [&str; 0] = [];
            // Replaces nothing, and stays as long as the desktop wants.
            let message = (APP, 0u32, APP, title, body, &actions[..], hints, -1i32);
            self.bus
                .call_method(Some(NAME), PATH, Some(NAME), "Notify", &message)
                .await
                .map(drop)
        }
    }
}

#[cfg(all(feature = "desktop", any(windows, target_os = "macos")))]
fn show_all(messages: Receiver<(String, String)>) {
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(APP_ID);
    for (title, body) in messages {
        let mut message = notify_rust::Notification::new();
        message.appname(APP).summary(&title).body(&body);
        #[cfg(windows)]
        message.app_id(APP_ID);
        let _ = message.show();
    }
}
#[cfg(not(any(
    target_os = "linux",
    all(feature = "desktop", any(windows, target_os = "macos"))
)))]
fn show_all(messages: Receiver<(String, String)>) {
    messages.iter().for_each(drop);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_name_the_vpn_and_quote_nobody() {
        for (event, expected) in [
            (Event::Lost, "Office was disconnected. Trying to reconnect."),
            (Event::Back, "Office is connected again."),
            (Event::NeedsSignIn, "Office needs you to sign in."),
            (Event::Question, "Office is waiting for your answer."),
            (
                Event::Stopped(&VpnError::Lost),
                "Office is disconnected. The VPN connection was lost.",
            ),
        ] {
            assert_eq!(text("Office", &event), expected);
        }
        let quoted = VpnError::PromptUnknown("alice at 192.0.2.1".into());
        assert!(!text("Office", &Event::Stopped(&quoted)).contains("alice"));
        assert_eq!(plain("a\n\u{202e}b\u{7}", TITLE), "a b");
        assert_eq!(plain(&"x".repeat(900), TITLE).len(), TITLE);
    }

    /// The worker is a stand-in: a test must not show anything on the developer's desktop.
    #[test]
    fn notifying_never_blocks() {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (count, counted) = std::sync::mpsc::channel();
        let stuck = worker(move |messages| {
            released.recv().unwrap();
            count.send(messages.iter().count()).unwrap();
        })
        .unwrap();
        let before = std::time::Instant::now();
        for _ in 0..100 {
            post(&stuck, "rs-termix", "Synthetic");
        }
        assert!(before.elapsed() < std::time::Duration::from_secs(1));
        release.send(()).unwrap();
        drop(stuck);
        // The first ones wait, the others are dropped.
        let limit = std::time::Duration::from_secs(5);
        assert_eq!(counted.recv_timeout(limit), Ok(QUEUE));
    }

    /// A synthetic notification service on a private bus.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_notification_reaches_the_desktop_without_markup() {
        use std::{
            collections::HashMap,
            io::{BufRead, BufReader},
            process::{Command, Stdio},
            sync::{Arc, Mutex},
        };
        type Shown = Arc<Mutex<Vec<(String, String)>>>;
        struct Desktop(Shown, bool);
        #[zbus::interface(name = "org.freedesktop.Notifications")]
        impl Desktop {
            fn get_capabilities(&self) -> Vec<&str> {
                if self.1 {
                    vec!["body", "body-markup"]
                } else {
                    vec!["body"]
                }
            }
            #[expect(clippy::too_many_arguments)]
            fn notify(
                &self,
                app: String,
                replaces: u32,
                _icon: String,
                title: String,
                body: String,
                actions: Vec<String>,
                _hints: HashMap<String, zbus::zvariant::OwnedValue>,
                _timeout: i32,
            ) -> u32 {
                assert!(app == APP && replaces == 0 && actions.is_empty());
                self.0.lock().unwrap().push((title, body));
                1
            }
        }
        let program = "/usr/bin/dbus-daemon";
        if !std::path::Path::new(program).is_file() {
            eprintln!("skipped: no dbus-daemon");
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        let text = format!(
            "<busconfig><type>custom</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            folder.path().display()
        );
        std::fs::write(&config, text).unwrap();
        let mut bus = Command::new(program)
            .arg(format!("--config-file={}", config.display()))
            .args(["--print-address", "--nofork", "--nosyslog"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let limit = std::time::Duration::from_secs(5);
        let mut address = String::new();
        let mut output = BufReader::new(bus.stdout.take().unwrap());
        output.read_line(&mut address).unwrap();
        for (markup, expected) in [(true, "A &lt;b&gt; &amp; c"), (false, "A <b> & c")] {
            let shown = Shown::default();
            let desktop = Desktop(shown.clone(), markup);
            let service = zbus::connection::Builder::address(address.trim())
                .unwrap()
                .name("org.freedesktop.Notifications")
                .unwrap()
                .serve_at("/org/freedesktop/Notifications", desktop)
                .unwrap()
                .build();
            let service = tokio::time::timeout(limit, service).await;
            let service = service.unwrap().unwrap();
            let daemon = linux::Daemon::open(Some(address.trim())).await.unwrap();
            daemon.show("rs-termix", "A <b> & c").await.unwrap();
            assert_eq!(
                *shown.lock().unwrap(),
                [("rs-termix".into(), expected.into())]
            );
            // Frees the name for the next one.
            service.close().await.unwrap();
        }
        bus.kill().unwrap();
        bus.wait().unwrap();
    }
}
