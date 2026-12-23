//! The desktop entry point owns the window and calls services directly.
//! Launching this mode never starts the HTTP server.
mod account;
mod catalog;
mod docker;
mod manager;
mod network;
mod projects;
mod screen;
mod scripts;
mod sessions;

use rs_termix_core::{Host, Store};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

slint::include_modules!();

// Avoid serial page faults across the native UI and font resources on a cold
// disk. The kernel can ignore these hints, and no pages are locked in RAM.
#[cfg(target_os = "linux")]
pub(super) fn prefetch() {
    use rustix::fs::{Advice, fadvise};
    use std::num::NonZeroU64;
    if let Ok(exe) = std::fs::File::open("/proc/self/exe")
        && let Ok(meta) = exe.metadata()
    {
        const BLOCK: u64 = 1024 * 1024;
        for offset in (0..meta.len()).step_by(BLOCK as usize) {
            let _ = fadvise(&exe, offset, NonZeroU64::new(BLOCK), Advice::WillNeed);
        }
    }
}

#[derive(Clone)]
struct Client {
    ui: slint::Weak<MainWindow>,
    store: Store,
    hosts: Rc<RefCell<Vec<Host>>>,
    saving: Rc<Cell<bool>>,
    sessions: Rc<RefCell<Vec<sessions::Tab>>>,
    manager: Rc<RefCell<manager::Manager>>,
    clipboard: Rc<RefCell<Option<arboard::Clipboard>>>,
    chat_epoch: Rc<Cell<u64>>,
    scripts: Rc<RefCell<scripts::Scripts>>,
    docker: crate::docker::Manager,
    docker_state: Rc<RefCell<docker::State>>,
    projects: crate::projects::Manager,
    project_state: Rc<RefCell<projects::State>>,
    network: crate::network::Manager,
    network_state: Rc<RefCell<network::State>>,
    account: crate::account::Manager,
    account_pending: Rc<Cell<bool>>,
    account_settings_dirty: Rc<Cell<bool>>,
    account_review_valid: Rc<Cell<bool>>,
    account_settings: Rc<RefCell<Option<rs_termix_sync::Settings>>>,
    account_generation: Rc<Cell<Option<u64>>>,
}

fn rows<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

impl Client {
    // Run network and database operations on Tokio. Only the Slint thread
    // touches widget handles, the PTY display or other view state.
    fn task<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&Self, &MainWindow, T) + 'static,
    ) {
        let job = tokio::spawn(work);
        let client = self.clone();
        slint::spawn_local(async move {
            let result = job.await;
            if let Some(ui) = client.ui.upgrade() {
                match result {
                    Ok(output) => done(&client, &ui, output),
                    Err(_) => ui.set_status("Operation interrupted".into()),
                }
            }
        })
        .expect("Slint UI thread");
    }

    fn copy(&self, ui: &MainWindow, text: String) {
        let mut slot = self.clipboard.borrow_mut();
        if slot.is_none() {
            *slot = arboard::Clipboard::new().ok();
        }
        let clipboard = slot.as_mut();
        ui.set_status(
            if clipboard.is_some_and(|c| c.set_text(text).is_ok()) {
                "Copied to clipboard"
            } else {
                "Clipboard unavailable"
            }
            .into(),
        );
    }

    fn action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "new-host" | "edit" | "pin" | "save" | "delete" | "confirm-delete" | "quick-save"
            | "search" | "hosts-prev" | "hosts-next" | "import" => {
                self.catalog_action(ui, action, arg)
            }
            "connect" | "quick-connect" | "select-session" | "close-session" | "disconnect"
            | "split" | "split-direction" | "copy-terminal" | "paste-terminal" => {
                self.session_action(ui, action, arg)
            }
            a if a.starts_with("account-") => self.account_action(ui, a),
            a if a.starts_with("project-") => self.project_action(ui, a, arg),
            a if a.starts_with("docker-") => self.docker_action(ui, action, arg),
            a if a.starts_with("network-") => self.network_action(ui, action, arg),
            a if a.starts_with("script") => self.script_action(ui, action, arg),
            "copy-mcp" => self.copy(ui, ui.get_mcp_command().to_string()),
            "ai-send" => self.ask(ui),
            "clear-chat" => {
                self.chat_epoch.set(self.chat_epoch.get().wrapping_add(1));
                ui.set_ai_transcript("".into());
                ui.set_ai_prompt("".into());
                ui.set_ai_key("".into());
            }
            _ => self.file_action(ui, action, arg),
        }
    }

    fn ask(&self, ui: &MainWindow) {
        let prompt = ui.get_ai_prompt().to_string();
        if ui.get_ai_busy() {
            return;
        }
        if prompt.trim().is_empty() || prompt.len() > 16000 {
            ui.set_status("Enter a message up to 16,000 bytes".into());
            return;
        }
        let endpoint = ui.get_ai_endpoint().trim().trim_end_matches('/').to_owned();
        let model = ui.get_ai_model().trim().to_owned();
        let mut key = ui.get_ai_key().to_string();
        // A key supplied by the environment must never follow an endpoint edit.
        if key.is_empty() && endpoint == ai_base().trim_end_matches('/') {
            key = std::env::var("RS_TERMIX_AI_API_KEY").unwrap_or_default();
        }
        if key.trim().is_empty() || model.is_empty() {
            ui.set_status("Enter a model and API key for this endpoint".into());
            return;
        }
        let Ok(ai) = crate::make_ai(key, endpoint, model) else {
            ui.set_status("Use a valid HTTPS chat API base URL".into());
            return;
        };
        let epoch = self.chat_epoch.get();
        ui.set_ai_busy(true);
        ui.set_ai_prompt("".into());
        ui.set_status("Waiting for AI response…".into());
        let history = ui.get_ai_transcript();
        let log = if history.len() > 128_000 {
            ""
        } else {
            history.as_str()
        };
        ui.set_ai_transcript(format!("{log}You\n{prompt}\n\n").into());
        self.task(
            async move { crate::ai::ask(&ai, &prompt).await },
            move |this, ui, result| {
                ui.set_ai_busy(false);
                if this.chat_epoch.get() != epoch {
                    ui.set_status("Chat cleared".into());
                    return;
                }
                let (answer, label) = match result {
                    Ok(s) => (s, "Assistant"),
                    Err(e) => (e.to_string(), "Provider error"),
                };
                ui.set_ai_transcript(
                    format!("{}{label}\n{answer}\n\n", ui.get_ai_transcript()).into(),
                );
                ui.set_status(label.into());
            },
        );
    }
}

fn ai_base() -> String {
    std::env::var("RS_TERMIX_AI_BASE_URL").unwrap_or_else(|_| "https://api.deepseek.com".into())
}

pub(super) async fn run(store: Store, db: PathBuf) -> anyhow::Result<()> {
    let hosts = store.list_hosts().await?;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .map_err(|e| anyhow::anyhow!("Could not start window system: {e}"))?;
    let ui = MainWindow::new().map_err(|e| anyhow::anyhow!("Could not open rs-termix: {e}"))?;
    let client = Client {
        ui: ui.as_weak(),
        store: store.clone(),
        hosts: Rc::new(RefCell::new(hosts)),
        saving: Default::default(),
        sessions: Default::default(),
        manager: Default::default(),
        clipboard: Default::default(),
        chat_epoch: Default::default(),
        scripts: Default::default(),
        docker: crate::docker::Manager::new(&db, true),
        docker_state: Default::default(),
        projects: crate::projects::Manager::new(&db, store.clone(), true),
        project_state: Default::default(),
        network: crate::network::Manager::new(true, true),
        network_state: Default::default(),
        account: crate::account::Manager::new(store.clone(), &db, true),
        account_pending: Default::default(),
        account_settings_dirty: Default::default(),
        account_review_valid: Default::default(),
        account_settings: Default::default(),
        account_generation: Default::default(),
    };
    client.show_hosts(&ui, "", 0);
    ui.set_version_text(concat!("v", env!("CARGO_PKG_VERSION")).into());
    ui.set_uptime_text("0m".into());
    let tick = slint::Timer::default();
    let opened = std::time::Instant::now();
    let window = ui.as_weak();
    tick.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(60),
        move || {
            if let Some(ui) = window.upgrade() {
                ui.set_uptime_text(format!("{}m", opened.elapsed().as_secs() / 60).into());
            }
        },
    );
    ui.set_activity("Your activity appears here as you work.".into());
    ui.set_status("Local workspace  ·  SQLite".into());
    ui.set_ai_endpoint(ai_base().into());
    ui.set_ai_model(
        std::env::var("RS_TERMIX_AI_MODEL")
            .unwrap_or_else(|_| "deepseek-flash".into())
            .into(),
    );
    let config = serde_json::json!({"mcpServers":{"rs-termix":{
        "command":std::env::current_exe()?,
        "args":["--db",std::path::absolute(db)?,"mcp"]
    }}});
    ui.set_mcp_command(serde_json::to_string_pretty(&config)?.into());
    let controller = client.clone();
    ui.on_action(move |action, arg| {
        if let Some(window) = controller.ui.upgrade() {
            controller.action(&window, &action, &arg);
        }
    });
    client.account_action(&ui, "account-poll");
    client.install_terminal_input(&ui);
    let controller = client.clone();
    ui.window().on_winit_window_event(move |_, event| {
        if let Some(window) = controller.ui.upgrade() {
            match event {
                WindowEvent::DroppedFile(path) => controller.dropped(&window, path.clone()),
                WindowEvent::RedrawRequested => controller.draw_terminals(&window),
                _ => {}
            }
        }
        EventResult::Propagate
    });
    // Route normal process termination through the same cleanup as window close.
    let shutdown = tokio::spawn(async {
        super::shutdown_signal().await;
        let _ = slint::quit_event_loop();
    });
    let result = ui.run();
    shutdown.abort();
    client.network.shutdown().await;
    client.sessions.borrow_mut().clear();
    result.map_err(|e| anyhow::anyhow!("Desktop event loop failed: {e}"))
}
