//! The desktop entry point owns the window and calls services directly.
//! Launching this mode never starts the HTTP server.
mod account;
#[cfg(test)]
mod account_tests;
mod background;
mod catalog;
mod command_palette;
mod dashboard;
#[cfg(test)]
mod dashboard_tests;
mod destinations;
mod docker;
#[cfg(test)]
mod docker_tests;
#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod hosts_tests;
mod keys;
#[cfg(test)]
mod keys_tests;
mod manager;
mod mcp;
mod network;
mod notice;
mod projects;
mod prompts;
mod scripts;
mod sessions;
#[cfg(test)]
mod ssh_tests;
mod term;
#[cfg(test)]
mod terminal_tests;
#[cfg(test)]
mod tests;
mod tools;
mod workspace;

use keys::quits;
use notice::Notice as _;
use rs_termix_core::{Host, Store};
use slint::winit_030::{
    EventResult, WinitWindowAccessor,
    winit::{
        event::WindowEvent,
        keyboard::{Key, ModifiersState},
    },
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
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
    // Tabs that wait for a yes to be closed.
    closing_tabs: Rc<RefCell<Vec<String>>>,
    sessions: Rc<RefCell<Vec<sessions::Tab>>>,
    // By tab id, kept while the session is open, so that a pane that moves or
    // comes back shows the same rows. See `show_panes`.
    terminal_rows: Rc<RefCell<HashMap<String, TerminalRows>>>,
    manager: Rc<RefCell<manager::Manager>>,
    tools: Rc<RefCell<tools::Tools>>,
    palette: Rc<RefCell<command_palette::State>>,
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
    files: crate::files::Manager,
    stats: crate::stats::Manager,
    dashboard_state: Rc<RefCell<dashboard::State>>,
}

/// What one terminal keeps beside its entry in `panes`: the row images of its
/// screen, one model for as long as the session is open, and where it stands.
#[derive(Default)]
struct TerminalRows {
    lines: Rc<VecModel<slint::Image>>,
    view: TermView,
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
        let client = Self {
            ui: ui.as_weak(),
            store: store.clone(),
            hosts: Rc::new(RefCell::new(hosts)),
            saving: Default::default(),
            edit_private_key: Default::default(),
            edit_ssh: Default::default(),
            ssh_state: Default::default(),
            destinations: Rc::new(destinations::Destinations::open(&db)),
            workspace: Default::default(),
            closing_tabs: Default::default(),
            sessions: Default::default(),
            terminal_rows: Default::default(),
            manager: Default::default(),
            tools: Default::default(),
            palette: Default::default(),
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
            files: crate::files::Manager::new(ssh.clone()),
            stats: crate::stats::Manager::new(ssh.clone()),
            dashboard_state: Default::default(),
            ssh,
            db,
        };
        notice::install(ui);
        client.install_files(ui);
        client.install_docker(ui);
        client.install_dashboard(ui);
        client.install_projects(ui);
        client.install_scripts(ui);
        client.install_hosts(ui);
        client.install_editor(ui);
        client.install_account(ui);
        client.install_assistant(ui);
        client.install_terminal(ui);
        client.install_palette(ui);
        client.install_keys(ui);
        client
    }

    /// Replace the pane list. The only place that adds, removes or moves panes, so
    /// `pane-lines` and `pane-views` keep its length and order.
    fn show_panes(&self, ui: &MainWindow, panes: Vec<PaneInfo>) {
        let mut kept = self.terminal_rows.borrow_mut();
        let open = self.sessions.borrow();
        kept.retain(|id, _| open.iter().any(|tab| &tab.id == id));
        let (lines, views): (Vec<ModelRc<slint::Image>>, Vec<TermView>) = panes
            .iter()
            .map(|pane| {
                if pane.page != "terminal" {
                    return Default::default();
                }
                let terminal = kept.entry(pane.id.to_string()).or_default();
                (terminal.lines.clone().into(), terminal.view.clone())
            })
            .unzip();
        drop((open, kept));
        ui.set_pane_lines(rows(lines));
        ui.set_pane_views(rows(views));
        ui.set_panes(rows(panes));
        self.sync_terminals(ui);
    }

    // Run network and database operations on Tokio. Only the Slint thread
    // touches widget handles, the PTY display or other view state.
    // `failed` runs instead of `done` when the work panics or is cancelled. It
    // clears what the caller set to show that the work runs.
    fn task<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&Self, &MainWindow, T) + 'static,
        failed: impl FnOnce(&Self, &MainWindow) + 'static,
    ) {
        let job = tokio::spawn(work);
        let client = self.clone();
        slint::spawn_local(async move {
            let result = job.await;
            if let Some(ui) = client.ui.upgrade() {
                settle(
                    result,
                    |output| done(&client, &ui, output),
                    || {
                        ui.failed("Operation interrupted".into());
                        failed(&client, &ui);
                    },
                );
            }
        })
        .expect("Slint UI thread");
    }

    /// The handler of a pane's `action`, which gets the panel, the name and the
    /// argument for as long as the window exists.
    fn handler(
        &self,
        run: impl Fn(&Client, &MainWindow, &str, &str, &str) + 'static,
    ) -> impl FnMut(SharedString, SharedString, SharedString) + 'static {
        let client = self.clone();
        move |panel, name, arg| {
            if let Some(ui) = client.ui.upgrade() {
                run(&client, &ui, &panel, &name, &arg);
            }
        }
    }

    /// For a pane whose names are those of the window's own actions.
    fn forward(&self) -> impl FnMut(SharedString, SharedString, SharedString) + 'static {
        self.handler(|client, ui, _, name, arg| client.action(ui, name, arg))
    }

    /// Through the terminal's clipboard, which on Wayland is the window's own.
    fn copy(&self, ui: &MainWindow, text: String) {
        self.put(ui, text, "Copied to clipboard");
    }

    fn action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "palette" => self.open_palette(ui),
            "pane-answered" => self.next_dialog(ui),
            "startup-preference" => self.startup_preference(ui, arg == "on"),
            "layout-list" | "layout-load" | "layout-save" | "layout-delete" => {
                self.layouts(ui, action, arg)
            }
            "workspace-select" | "workspace-split" | "workspace-close" => {
                self.workspace_action(ui, action, arg)
            }
            a if a.starts_with("tab-") => self.workspace_action(ui, action, arg),
            "key-paste" | "key-file" | "key-remove" | "key-keep" | "editor-cancel" => {
                self.catalog_action(ui, action, arg)
            }
            "new-host" | "edit" | "pin" | "save" | "save-connect" | "delete" | "confirm-delete"
            | "quick-save" | "search" | "import" => self.catalog_action(ui, action, arg),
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
            "copy-mcp" | "clear-chat" => self.assistant_action(ui, action, arg),
            a if a.starts_with("ai-") || a.starts_with("mcp-") => {
                self.assistant_action(ui, action, arg)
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
            |_, ui| {
                ui.set_diagnostics_busy(false);
                ui.set_diagnostics_notice("".into());
            },
        );
    }

    /// After a dialog that returned nothing: say so if none could open at all.
    fn check_chooser(&self, show: impl FnOnce(&MainWindow, &str) + 'static) {
        self.task(
            chooser_missing(),
            move |_, ui, missing| {
                if missing {
                    show(ui, NO_CHOOSER);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// Whether the window may close now. While a project changes infrastructure,
    /// or a transfer, a Docker job or another project run would be stopped, the
    /// user confirms first. A termination signal does not come here.
    fn may_close(&self, ui: &MainWindow) -> bool {
        if self.closing.get() {
            return true;
        }
        let changing = self.project_state.borrow().changing();
        let mut busy = self.files.busy();
        busy.extend(self.tools.borrow().transfers());
        busy.extend(self.docker.busy());
        // An apply or a playbook has its own warning, which says more.
        if changing.is_none() {
            busy.extend(self.projects.busy());
        }
        let others = crate::busy::sentence(&busy).map(|s| format!("{s} Quitting stops them."));
        let others = match (self.unsaved_editor(ui), others) {
            (Some(editor), Some(others)) => Some(format!("{editor} {others}")),
            (editor, others) => editor.or(others),
        };
        // A draft of the Files editor.
        let others = match (self.unsaved_files(ui), others) {
            (Some(editor), Some(others)) => Some(format!("{editor} {others}")),
            (editor, others) => editor.or(others),
        };
        let (kind, text, button) = match (changing, others) {
            (Some(action), others) => {
                let (text, button) = projects::closing(action, projects::CAN_INTERRUPT);
                let text = match others {
                    Some(others) => format!("{text} {others}"),
                    None => text.into(),
                };
                (action, text, button)
            }
            (None, Some(others)) => ("busy", others, "Quit anyway"),
            (None, None) => return true,
        };
        ui.set_close_warning_text(text.into());
        ui.set_close_warning_button(button.into());
        ui.set_close_warning(kind.into());
        false
    }
}

/// How a task ended: with its output, or by a panic or a cancellation.
fn settle<T>(
    result: Result<T, tokio::task::JoinError>,
    done: impl FnOnce(T),
    failed: impl FnOnce(),
) {
    match result {
        Ok(output) => done(output),
        Err(_) => failed(),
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
    client.show_hosts(&ui, "");
    client.workspace_action(&ui, "open-page", "dashboard");
    ui.set_version_text(concat!("v", env!("CARGO_PKG_VERSION")).into());
    if let Ok(settings) = settings {
        client.set_desktop_settings(&ui, settings);
    }
    ui.set_ai_endpoint(mcp::ai_base().into());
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
    client.account_action(&ui, "account-poll", "");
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
                WindowEvent::CursorLeft { .. } => pointer.set(None),
                WindowEvent::HoveredFile(_) => {
                    controller.file_hover(&window, pointer.get(), true);
                }
                WindowEvent::HoveredFileCancelled => {
                    pointer.set(None);
                    controller.file_hover(&window, None, false);
                }
                // A click anywhere in a pane makes it the one in use.
                WindowEvent::MouseInput { state, .. } if state.is_pressed() => {
                    if let Some((x, y)) = pointer.get()
                        && !window.invoke_dialog_shown()
                        && let Some(index) = window
                            .get_panes()
                            .iter()
                            .position(|p| window.invoke_inside_pane(p.id, x, y))
                    {
                        window.set_focused_pane(index as i32);
                    }
                }
                WindowEvent::DroppedFile(path) => {
                    controller.file_hover(&window, None, false);
                    if controller.for_network(&window, path, pointer.get()) {
                        controller.network_dropped(&window, path.clone());
                    } else {
                        controller.dropped(&window, path.clone(), pointer.get());
                    }
                }
                // A terminal that nobody sees draws nothing.
                WindowEvent::Occluded(occluded) => {
                    controller.terminals_occluded(&window, *occluded);
                }
                WindowEvent::Focused(_) => controller.sync_terminals(&window),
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
        client.files.shutdown().await;
        client.stats.shutdown().await;
        client.sessions.borrow_mut().clear();
        term::join_workers();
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
    client.files.shutdown().await;
    client.stats.shutdown().await;
    client.sessions.borrow_mut().clear();
    term::join_workers();
    client.ssh.shutdown().await;
    startup_saved?;
    result.map_err(|e| anyhow::anyhow!("Desktop event loop failed: {e}"))
}

#[cfg(test)]
mod task_tests {
    use super::settle;

    async fn ran(job: tokio::task::JoinHandle<u8>) -> (Option<u8>, bool) {
        let (mut done, mut failed) = (None, false);
        settle(job.await, |n| done = Some(n), || failed = true);
        (done, failed)
    }

    #[tokio::test]
    async fn only_a_task_that_panics_or_is_cancelled_runs_failed() {
        let finished = tokio::spawn(async { 7 });
        assert_eq!(ran(finished).await, (Some(7), false));
        let panics = tokio::spawn(async { panic!("synthetic panic") });
        assert_eq!(ran(panics).await, (None, true));
        let cancelled = tokio::spawn(std::future::pending());
        cancelled.abort();
        assert_eq!(ran(cancelled).await, (None, true));
    }
}
