//! The desktop entry point owns the window and calls services directly.
//! Launching this mode never starts the HTTP server.
mod account;
mod background;
mod catalog;
mod destinations;
mod docker;
mod manager;
mod network;
mod projects;
mod prompts;
mod screen;
mod scripts;
mod sessions;
#[cfg(test)]
mod ssh_tests;
#[cfg(test)]
mod tests;
mod tools;
mod workspace;

use rs_termix_core::{Host, Store};
use slint::winit_030::{
    EventResult, WinitWindowAccessor,
    winit::{
        event::WindowEvent,
        keyboard::{Key, ModifiersState},
    },
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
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
    edit_private_key: Rc<RefCell<Option<zeroize::Zeroizing<String>>>>,
    // The SSH choices the editor opened with. None until they are read.
    edit_ssh: Rc<Cell<Option<catalog::SshChoice>>>,
    ssh: crate::ssh::Engine,
    ssh_state: Rc<prompts::State>,
    destinations: Rc<destinations::Destinations>,
    workspace: Rc<RefCell<workspace::Workspace>>,
    sessions: Rc<RefCell<Vec<sessions::Tab>>>,
    manager: Rc<RefCell<manager::Manager>>,
    tools: Rc<RefCell<tools::Tools>>,
    clipboard: Rc<RefCell<Option<arboard::Clipboard>>>,
    chat_epoch: Rc<Cell<u64>>,
    chat_cancel: Rc<RefCell<Option<tokio::sync::oneshot::Sender<()>>>>,
    db: PathBuf,
    scripts: Rc<RefCell<scripts::Scripts>>,
    docker: crate::docker::Manager,
    docker_state: Rc<RefCell<docker::State>>,
    projects: crate::projects::Manager,
    project_state: Rc<RefCell<projects::State>>,
    network: crate::network::Manager,
    network_state: Rc<RefCell<network::State>>,
    background: Rc<background::State>,
    account: crate::account::Manager,
    account_pending: Rc<Cell<bool>>,
    // Explicit layouts own pane orientation across account polling.
    layout_orientation: Rc<Cell<bool>>,
    startup_write: Rc<RefCell<Option<tokio::sync::watch::Receiver<bool>>>>,
    account_settings_dirty: Rc<Cell<bool>>,
    account_review_valid: Rc<Cell<bool>>,
    account_settings: Rc<RefCell<Option<rs_termix_sync::Settings>>>,
    account_generation: Rc<Cell<Option<u64>>>,
    // The user confirmed closing while a project changes infrastructure.
    closing: Rc<Cell<bool>>,
}

fn rows<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

impl Client {
    fn new(ui: &MainWindow, store: Store, hosts: Vec<Host>, db: PathBuf) -> Self {
        let ssh = crate::ssh::Engine::new(store.clone(), &db);
        Self::with_engine(ui, store, hosts, db, ssh)
    }

    fn with_engine(
        ui: &MainWindow,
        store: Store,
        hosts: Vec<Host>,
        db: PathBuf,
        ssh: crate::ssh::Engine,
    ) -> Self {
        ui.on_project_clones(|source| projects::clones(&source));
        Self {
            ui: ui.as_weak(),
            store: store.clone(),
            hosts: Rc::new(RefCell::new(hosts)),
            saving: Default::default(),
            edit_private_key: Default::default(),
            edit_ssh: Default::default(),
            ssh_state: Default::default(),
            destinations: Rc::new(destinations::Destinations::open(&db)),
            workspace: Default::default(),
            sessions: Default::default(),
            manager: Default::default(),
            tools: Default::default(),
            clipboard: Default::default(),
            chat_epoch: Default::default(),
            chat_cancel: Default::default(),
            scripts: Default::default(),
            docker: crate::docker::Manager::new(&db, true).with_engine(ssh.clone()),
            docker_state: Default::default(),
            projects: crate::projects::Manager::new(&db, store.clone(), true),
            project_state: Default::default(),
            network: crate::network::Manager::new(&db, true, true).with_engine(ssh.clone()),
            network_state: Default::default(),
            background: Default::default(),
            account: crate::account::Manager::new(store, &db, true),
            account_pending: Default::default(),
            layout_orientation: Default::default(),
            startup_write: Default::default(),
            account_settings_dirty: Default::default(),
            account_review_valid: Default::default(),
            account_settings: Default::default(),
            account_generation: Default::default(),
            closing: Default::default(),
            ssh,
            db,
        }
    }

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
            "startup-preference" => self.startup_preference(ui, arg == "on"),
            "layout-list" | "layout-load" | "layout-save" | "layout-delete" => {
                self.layouts(ui, action, arg)
            }
            "workspace-select" | "workspace-split" | "workspace-close" => {
                self.workspace_action(ui, action, arg)
            }
            "key-paste" | "key-file" | "key-remove" | "key-keep" | "editor-cancel" => {
                self.catalog_action(ui, action, arg)
            }
            "new-host" | "edit" | "pin" | "save" | "save-connect" | "delete" | "confirm-delete"
            | "quick-save" | "search" | "hosts-prev" | "hosts-next" | "import" => {
                self.catalog_action(ui, action, arg)
            }
            "connect" | "connect-confirm" | "connect-cancel" | "quick-connect"
            | "select-session" | "close-session" | "disconnect" | "reconnect" | "resume"
            | "terminal-host-key" | "split" | "split-direction" | "copy-terminal"
            | "paste-terminal" => self.session_action(ui, action, arg),
            a if a.starts_with("ssh-") => self.ssh_action(ui, a, arg),
            a if a.starts_with("account-") => self.account_action(ui, a, arg),
            a if a.starts_with("project-") => self.project_action(ui, a, arg),
            a if a.starts_with("docker-") => self.docker_action(ui, action, arg),
            a if a.starts_with("network-") => self.network_action(ui, action, arg),
            a if a.starts_with("script") => self.script_action(ui, action, arg),
            "diagnostics" => self.export_diagnostics(ui),
            "window-close" => self.close_confirmed(ui),
            "window-open" => self.open_window(ui),
            "app-quit" => self.quit(ui, false),
            "copy-mcp" => self.copy(ui, ui.get_mcp_command().to_string()),
            "ai-send" => self.ask(ui),
            "ai-stop" => self.stop_ai(ui),
            "ai-provider" => {
                if !ui.get_ai_busy() {
                    if ui.get_ai_provider() == arg {
                        return;
                    }
                    ui.set_ai_key("".into());
                    ui.set_ai_provider(arg.into());
                    ui.set_status(
                        match arg {
                            "codex" => "Use codex login on this device to sign in",
                            "claude" => "Use claude auth login on this device to sign in",
                            "deepseek" => {
                                "Sends to https://api.deepseek.com with a dedicated DeepSeek key"
                            }
                            _ => "Sends to the HTTPS endpoint shown below",
                        }
                        .into(),
                    );
                }
            }
            "ai-preview" => {
                let store = self.store.clone();
                let epoch = self.chat_epoch.get();
                self.task(
                    async move { crate::mcp_server::summary_text(&store).await },
                    move |this, ui, result| {
                        if epoch != this.chat_epoch.get() {
                            return;
                        }
                        match result {
                            Ok(summary) => {
                                let current = ui.get_ai_prompt();
                                let draft = if current.is_empty() {
                                    summary
                                } else {
                                    format!("{current}\n\n{summary}")
                                };
                                if draft.len() <= 16_000 {
                                    ui.set_ai_prompt(draft.into());
                                } else {
                                    ui.set_status(
                                        "Shorten your prompt before inserting the counts".into(),
                                    );
                                }
                            }
                            Err(_) => ui.set_status("Could not preview workspace counts".into()),
                        }
                    },
                );
            }
            "mcp-config" => {
                ui.set_mcp_client(arg.into());
                self.refresh_mcp(ui);
            }
            "mcp-scope" => self.refresh_mcp(ui),
            "clear-chat" => {
                self.stop_ai(ui);
                ui.set_ai_transcript("".into());
                ui.set_ai_prompt("".into());
                ui.set_ai_key("".into());
            }
            _ => self.file_action(ui, action, arg),
        }
    }

    fn export_diagnostics(&self, ui: &MainWindow) {
        if ui.get_diagnostics_busy() {
            return;
        }
        ui.set_diagnostics_busy(true);
        ui.set_diagnostics_notice("Choose where to save the report…".into());
        let db = self.db.clone();
        self.task(
            async move {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Save diagnostics")
                    .set_file_name("rs-termix-diagnostics.txt")
                    .save_file()
                    .await?;
                Some(save_diagnostics(&db, file.path()).await)
            },
            |this, ui, saved| {
                if saved.is_none() {
                    this.check_chooser(|ui, text| {
                        ui.set_diagnostics_notice(
                            format!("{text} Or run: rs-termix diagnostics --output FILE").into(),
                        );
                        ui.set_status(text.into());
                    });
                }
                ui.set_diagnostics_busy(false);
                let notice = diagnostics_notice(saved);
                ui.set_diagnostics_notice(notice.as_str().into());
                ui.set_status(notice.into());
            },
        );
    }

    /// After a dialog that returned nothing: say so if none could open at all.
    fn check_chooser(&self, show: impl FnOnce(&MainWindow, &str) + 'static) {
        self.task(chooser_missing(), move |_, ui, missing| {
            if missing {
                show(ui, NO_CHOOSER);
            }
        });
    }

    /// Whether the window may close now. While a project changes infrastructure
    /// the user confirms first. A termination signal does not come here.
    fn may_close(&self, ui: &MainWindow) -> bool {
        let running = self.project_state.borrow().changing();
        match running {
            Some(action) if !self.closing.get() => {
                let (text, button) = projects::closing(action, projects::CAN_INTERRUPT);
                ui.set_close_warning_text(text.into());
                ui.set_close_warning_button(button.into());
                ui.set_close_warning(action.into());
                false
            }
            _ => true,
        }
    }

    fn stop_ai(&self, ui: &MainWindow) {
        self.chat_epoch.set(self.chat_epoch.get().wrapping_add(1));
        if let Some(cancel) = self.chat_cancel.borrow_mut().take() {
            let _ = cancel.send(());
        }
        ui.set_ai_busy(false);
        ui.set_status("Request stopped".into());
    }

    fn refresh_mcp(&self, ui: &MainWindow) {
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| {
                crate::mcp_server::client_config(
                    &exe,
                    &self.db,
                    &ui.get_mcp_client(),
                    ui.get_mcp_summary_only(),
                )
            });
        match result {
            Ok(config) => ui.set_mcp_command(config.into()),
            Err(_) => {
                ui.set_mcp_command("".into());
                ui.set_status("Could not generate MCP configuration".into());
            }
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
        let provider = ui.get_ai_provider().to_string();
        let ai = match provider.as_str() {
            "codex" | "claude" => {
                let found = crate::ai::runners::lookup(&provider);
                if !matches!(found, crate::ai::runners::Found::Usable(_)) {
                    ui.set_status(
                        if found == crate::ai::runners::Found::Exposed {
                            "CLI found but not used: other users can write to it or its folder"
                        } else if provider == "codex" {
                            "Install Codex CLI, then run codex login"
                        } else {
                            "Install Claude Code, then run claude auth login"
                        }
                        .into(),
                    );
                    return;
                }
                None
            }
            "deepseek" => match crate::ai::deepseek(
                ui.get_ai_key().to_string(),
                ui.get_ai_deepseek_model().to_string(),
            ) {
                Ok(ai) => Some(ai),
                Err(e) => {
                    ui.set_status(e.into());
                    return;
                }
            },
            _ => {
                let endpoint = ui.get_ai_endpoint().trim().trim_end_matches('/').to_owned();
                let model = ui.get_ai_model().trim().to_owned();
                let mut key = ui.get_ai_key().to_string();
                if key.is_empty() && endpoint == ai_base().trim_end_matches('/') {
                    key = std::env::var("RS_TERMIX_AI_API_KEY").unwrap_or_default();
                }
                if key.trim().is_empty() || model.is_empty() {
                    ui.set_status("Enter a model and API key for this endpoint".into());
                    return;
                }
                match crate::make_ai(key, endpoint, model) {
                    Ok(ai) => Some(ai),
                    Err(_) => {
                        ui.set_status("Use a valid HTTPS chat API base URL".into());
                        return;
                    }
                }
            }
        };
        let epoch = self.chat_epoch.get().wrapping_add(1);
        self.chat_epoch.set(epoch);
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        *self.chat_cancel.borrow_mut() = Some(cancel);
        ui.set_ai_busy(true);
        ui.set_ai_prompt("".into());
        ui.set_status(format!("Waiting for {}…", ui.get_ai_provider_label()).into());
        let history = ui.get_ai_transcript();
        let log = if history.len() > 128_000 {
            ""
        } else {
            history.as_str()
        };
        ui.set_ai_transcript(
            format!("{log}You → {}\n{prompt}\n\n", ui.get_ai_provider_label()).into(),
        );
        self.task(
            async move {
                tokio::select! {
                    biased;
                    _ = cancelled => None,
                    result = async {
                        if let Some(ai) = ai { crate::ai::ask(&ai, &prompt).await }
                        else { crate::ai::runners::ask(&provider, &prompt).await }
                    } => Some(result),
                }
            },
            move |this, ui, result| {
                if this.chat_epoch.get() != epoch {
                    return;
                }
                this.chat_cancel.borrow_mut().take();
                ui.set_ai_busy(false);
                let Some(result) = result else {
                    return;
                };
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

const NO_CHOOSER: &str =
    "No file dialog could open. Install zenity or a desktop portal (xdg-desktop-portal).";

/// rfd reports a dialog that could not open like one that was cancelled.
async fn chooser_missing() -> bool {
    #[cfg(target_os = "linux")]
    {
        let zenity = std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("zenity").is_file()));
        if zenity {
            return false;
        }
        let portal = async {
            let bus = zbus::Connection::session().await.ok()?;
            bus.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.portal.FileChooser", "version"),
            )
            .await
            .ok()
        };
        !matches!(
            tokio::time::timeout(std::time::Duration::from_secs(5), portal).await,
            Ok(Some(_))
        )
    }
    #[cfg(not(target_os = "linux"))]
    false
}

async fn save_diagnostics(db: &Path, file: &Path) -> std::io::Result<PathBuf> {
    let report = crate::diagnostics::report(db).await;
    tokio::fs::write(file, report).await?;
    Ok(file.into())
}

fn diagnostics_notice(saved: Option<std::io::Result<PathBuf>>) -> String {
    match saved {
        Some(Ok(path)) => format!("Diagnostics saved to {}", path.display()),
        Some(Err(error)) => format!("Could not save diagnostics. {error}"),
        None => "Diagnostics export cancelled.".into(),
    }
}

fn ai_base() -> String {
    std::env::var("RS_TERMIX_AI_BASE_URL").unwrap_or_else(|_| "https://api.deepseek.com".into())
}

/// Before the window system is used, so for a start that cannot go on.
#[cfg(not(windows))]
pub(super) fn show_error(text: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("rs-termix")
        .set_description(text)
        .show();
}

/// Shows the window for every second start, until the window has closed. Owns the lock of the
/// database until the process ends, because connections are still closed after the window.
async fn raises(
    mut instance: crate::instance::Instance,
    window: slint::Weak<MainWindow>,
    mut closed: tokio::sync::oneshot::Receiver<()>,
) {
    loop {
        // Winit cannot use the activation token for a window that already exists.
        let _token = tokio::select! {
            token = instance.raised() => token,
            _ = &mut closed => break,
        };
        let _ =
            window.upgrade_in_event_loop(|ui| ui.invoke_action("window-open".into(), "".into()));
    }
    instance.close();
    std::future::pending::<()>().await;
}
fn raise(ui: &MainWindow) {
    use slint::winit_030::winit::window::UserAttentionType;
    let _ = ui.show();
    ui.window().with_winit_window(|window| {
        window.set_minimized(false);
        window.focus_window();
        if !window.has_focus() {
            window.request_user_attention(Some(UserAttentionType::Informational));
        }
    });
}

/// Ctrl+Q, which a remote program may need: in a terminal it takes Shift as well. On macOS
/// the menu of the application has Cmd+Q.
fn quits(key: &str, modifiers: ModifiersState, terminal: bool) -> bool {
    let held = if terminal {
        ModifiersState::CONTROL | ModifiersState::SHIFT
    } else {
        ModifiersState::CONTROL
    };
    !cfg!(target_os = "macos") && key.eq_ignore_ascii_case("q") && modifiers == held
}

pub(super) async fn run(
    store: Store,
    db: PathBuf,
    instance: crate::instance::Instance,
) -> anyhow::Result<()> {
    let hosts = store.list_hosts().await?;
    let startup = store.desktop_startup().await;
    let settings = store.desktop_settings().await;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .map_err(|e| anyhow::anyhow!("Could not start window system: {e}"))?;
    let ui = MainWindow::new().map_err(|e| anyhow::anyhow!("Could not open rs-termix: {e}"))?;
    let client = Client::new(&ui, store.clone(), hosts, std::path::absolute(&db)?);
    client.show_hosts(&ui, "", 0);
    client.workspace_action(&ui, "open-page", "dashboard");
    ui.set_version_text(concat!("v", env!("CARGO_PKG_VERSION")).into());
    client.count_uptime(&ui);
    if let Ok(settings) = settings {
        client.set_desktop_settings(&ui, settings);
    }
    ui.set_activity("Your activity appears here as you work.".into());
    ui.set_status("Local workspace  ·  SQLite".into());
    ui.set_ai_endpoint(ai_base().into());
    ui.set_ai_model(
        std::env::var("RS_TERMIX_AI_MODEL")
            .unwrap_or_else(|_| "deepseek-flash".into())
            .into(),
    );
    if let Ok(model) = std::env::var("RS_TERMIX_DEEPSEEK_MODEL")
        && !model.trim().is_empty()
    {
        ui.set_ai_deepseek_model(model.into());
    }
    ui.set_ai_provider(
        if std::env::var("RS_TERMIX_AI_API_KEY").is_ok()
            || std::env::var("RS_TERMIX_AI_BASE_URL").is_ok()
        {
            "api"
        } else if std::env::var("RS_TERMIX_DEEPSEEK_API_KEY").is_ok() {
            "deepseek"
        } else {
            "codex"
        }
        .into(),
    );
    match startup {
        Ok((enabled, layout)) => {
            ui.set_restore_startup(enabled);
            if enabled && let Some(layout) = layout {
                client.restore_layout(&ui, layout);
            }
        }
        Err(_) => ui.set_startup_notice("Could not read startup preference.".into()),
    }
    client.refresh_mcp(&ui);
    let controller = client.clone();
    // A tool command can open a tab synchronously. Slint callback handlers are
    // not reentrant, so navigation must have its own callback.
    ui.on_navigate(move |page| {
        if let Some(window) = controller.ui.upgrade() {
            controller.workspace_action(&window, "open-page", &page);
        }
    });
    let controller = client.clone();
    ui.on_action(move |action, arg| {
        if let Some(window) = controller.ui.upgrade() {
            controller.action(&window, &action, &arg);
        }
    });
    let controller = client.clone();
    ui.on_tool_action(move |id, action, arg| {
        if let Some(window) = controller.ui.upgrade() {
            controller.tool_action(&window, &id, &action, &arg);
        }
    });
    client.account_action(&ui, "account-poll", "");
    client.install_terminal_input(&ui);
    client.watch_prompts();
    client.install_network(&ui);
    // Without an icon the program still works.
    if let Ok(tray) = Tray::new() {
        client.install_tray(tray);
    }
    let controller = client.clone();
    ui.window()
        .on_close_requested(move || match controller.ui.upgrade() {
            Some(window) => controller.close_requested(&window),
            None => slint::CloseRequestResponse::HideWindow,
        });
    client.install_workspace(&ui);
    let controller = client.clone();
    // Some native drag sources supply no cursor coordinates. In that case
    // use the destination chooser if there is more than one file pane.
    let pointer = Cell::new(None);
    let modifiers = Cell::new(ModifiersState::empty());
    ui.window().on_winit_window_event(move |_, event| {
        if let Some(window) = controller.ui.upgrade() {
            match event {
                WindowEvent::ModifiersChanged(now) => modifiers.set(now.state()),
                WindowEvent::KeyboardInput { event, .. }
                    if event.state.is_pressed()
                        && !event.repeat
                        && matches!(&event.logical_key, Key::Character(key)
                            if quits(key, modifiers.get(), window.get_terminal_focused())) =>
                {
                    if window.invoke_dialog_shown() {
                        return EventResult::Propagate;
                    }
                    controller.quit(&window, false);
                    return EventResult::PreventDefault;
                }
                WindowEvent::CursorMoved { position, .. } => {
                    let p = position.to_logical::<f32>(window.window().scale_factor().into());
                    pointer.set(Some((p.x, p.y)));
                }
                WindowEvent::CursorLeft { .. } | WindowEvent::HoveredFileCancelled => {
                    pointer.set(None);
                }
                WindowEvent::DroppedFile(path) => {
                    if controller.for_network(&window, path, pointer.get()) {
                        controller.network_dropped(&window, path.clone());
                    } else {
                        controller.dropped(&window, path.clone(), pointer.get());
                    }
                }
                WindowEvent::RedrawRequested => controller.draw_terminals(&window),
                _ => {}
            }
        }
        EventResult::Propagate
    });
    let (closed, closing) = tokio::sync::oneshot::channel();
    tokio::spawn(raises(instance, ui.as_weak(), closing));
    client.network.watch_sleep();
    let (network, catalog) = (client.network.clone(), store.clone());
    // The event loop starts it, so the window is there first.
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        tokio::spawn(async move { network.vpn_launch(&catalog).await });
    });
    // Route normal process termination through the same cleanup as window close.
    let shutdown = tokio::spawn(async {
        super::shutdown_signal().await;
        let _ = slint::quit_event_loop();
    });
    // A panic in a callback unwinds through the event loop. Close connections
    // before the process exits instead of leaving a dead window and its children.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ui.show()?;
        // It goes on without a window.
        slint::run_event_loop_until_quit()
    }));
    shutdown.abort();
    drop(closed);
    let Ok(result) = result else {
        // Not stop_ai: leave the failed window alone.
        if let Some(cancel) = client.chat_cancel.borrow_mut().take() {
            let _ = cancel.send(());
        }
        client.network.shutdown().await;
        client.sessions.borrow_mut().clear();
        client.ssh.shutdown().await;
        anyhow::bail!(
            "rs-termix stopped after an unexpected error. A crash report was saved in the logs folder of its data directory."
        );
    };
    let _ = ui.hide();
    // Finish an explicit preference change even if the window closed immediately.
    let pending = client.startup_write.borrow_mut().take();
    if let Some(mut pending) = pending {
        let _ = pending.wait_for(|finished| *finished).await;
    }
    let startup_saved = if ui.get_restore_startup() {
        store
            .record_desktop_exit(&client.layout_snapshot(&ui))
            .await
    } else {
        Ok(())
    };
    client.stop_ai(&ui);
    client.network.shutdown().await;
    client.sessions.borrow_mut().clear();
    client.ssh.shutdown().await;
    startup_saved?;
    result.map_err(|e| anyhow::anyhow!("Desktop event loop failed: {e}"))
}
