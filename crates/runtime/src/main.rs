// The desktop must not open a console window. diagnostics::console reconnects
// command-line use to the invoking terminal.
#![cfg_attr(
    all(windows, feature = "desktop", not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]
mod account;
mod ai;
// Without a window nothing asks before it closes.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod busy;
mod credentials;
#[cfg(feature = "desktop")]
mod desktop;
mod diagnostics;
mod docker;
mod files;
mod github_sync;
mod identity;
// Without a window there is nothing to raise.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod instance;
mod network;
#[cfg(feature = "desktop")]
mod notify;
mod projects;
mod scripts;
mod ssh;
mod stats;
mod streams;
mod terminal;
mod terminal_gateway;
mod assets {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"));
}
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use clap::{Parser, Subcommand};
use rs_termix_core::{NewHost, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone, Parser)]
#[command(
    version,
    about = "Local-first SSH host catalog",
    after_help = "AI uses local Codex or Claude Code sign-in on demand, RS_TERMIX_DEEPSEEK_API_KEY for DeepSeek, or RS_TERMIX_AI_API_KEY for a compatible endpoint. Browser CLI use requires serve --enable-ai-runners.\nSync uses RS_TERMIX_GITHUB_TOKEN and RS_TERMIX_SYNC_PASSPHRASE (at least 12 characters). Sync previews unless --apply is given."
)]
struct Cli {
    /// Check the local VPN installation without signing in or changing the network.
    #[arg(long, exclusive = true)]
    check_vpn: bool,
    #[arg(
        long,
        help = "SQLite database path (default: app-local rs-termix/hosts.sqlite3 under XDG_DATA_HOME, LOCALAPPDATA, or ~/.local/share)"
    )]
    db: Option<PathBuf>,
    /// Use only this OpenSSH identity for terminal, tunnel and SFTP sessions.
    #[arg(long)]
    identity_file: Option<PathBuf>,
    /// Require a matching host key in this dedicated OpenSSH known_hosts file.
    #[arg(long)]
    known_hosts: Option<PathBuf>,
    /// Use this SSH engine for every host: the built-in one, or system OpenSSH.
    /// Without it, each saved host has its own setting.
    #[arg(long, global = true, value_parser = ["builtin", "system"])]
    ssh_engine: Option<String>,
    /// Write more detail to the log file. RS_TERMIX_LOG=error|warn|info|debug|trace|off sets the level.
    #[arg(long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Clone, Subcommand)]
enum Command {
    /// Launch the native Slint desktop workspace without a local web server.
    #[cfg(feature = "desktop")]
    Desktop,
    /// Serve the embedded UI and authenticated local API on 127.0.0.1 only.
    #[command(
        after_help = "Open the full printed URL to authorize API access. Use RS_TERMIX_DEEPSEEK_API_KEY for DeepSeek or RS_TERMIX_AI_API_KEY with optional RS_TERMIX_AI_BASE_URL and RS_TERMIX_AI_MODEL for a compatible HTTPS provider."
    )]
    Serve {
        #[arg(
            long,
            default_value_t = 4317,
            help = "Loopback TCP port (0 chooses an available port)"
        )]
        port: u16,
        #[arg(
            long,
            help = "Allow SSH terminals and reviewed SSH tunnels on the runtime machine"
        )]
        enable_terminal: bool,
        /// Allow system VPN connections on this computer using OpenConnect.
        #[arg(long)]
        enable_vpn: bool,
        /// Allow Docker access on this machine and saved SSH targets. This can control the host.
        #[arg(long)]
        enable_docker: bool,
        /// Allow local infrastructure files, GitHub checkouts and reviewed Terraform and Ansible runs.
        #[arg(long)]
        enable_projects: bool,
        /// Enable GitHub sign-in and encrypted workspace sync on this runtime.
        #[arg(long)]
        enable_sync: bool,
        /// Allow authenticated local browser requests to use the runtime's signed-in Codex and Claude Code CLIs. May consume plan usage.
        #[arg(long)]
        enable_ai_runners: bool,
    },
    /// Serve read-only MCP tools over local stdio. The default includes profile metadata.
    Mcp {
        /// Expose only workspace counts. Disable listing and searching host metadata.
        #[arg(long)]
        summary_only: bool,
    },
    /// Preview a local unencrypted Termix JSON export; writes require --apply.
    Import {
        #[arg(help = "Local Termix JSON export, at most 16 MiB")]
        file: PathBuf,
        #[arg(long, help = "Commit the previewed changes to the local database")]
        apply: bool,
        #[arg(
            long,
            help = "Import available private keys locally, including matching hosts missing a key"
        )]
        include_keys: bool,
    },
    /// Print saved host metadata as JSON without opening SSH connections.
    Hosts,
    /// Collect version, tool and log details for a bug report, with secrets removed.
    Diagnostics {
        /// Write a new file instead of printing.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Preview encrypted profiles and bookmarks. Add --workspace for all supported categories.
    #[command(
        after_help = "Requires RS_TERMIX_GITHUB_TOKEN and RS_TERMIX_SYNC_PASSPHRASE (at least 12 characters). Uses only rs-termix/profiles.age. No remote or local changes without --apply. Conflicts block publication; use a separate private configuration repo, never the rs-termix source repo."
    )]
    Sync {
        #[arg(help = "Existing private config repository as OWNER/REPO")]
        repo: String,
        #[arg(
            long,
            help = "Publish encrypted profiles and saved folders, then apply them locally in one transaction"
        )]
        apply: bool,
        /// Include settings, scripts, tunnels, VPN definitions and named layouts.
        #[arg(long)]
        workspace: bool,
    },
}
impl Command {
    /// For the commands that need the database for themselves.
    fn role(&self) -> Option<instance::Role> {
        match self {
            #[cfg(feature = "desktop")]
            Self::Desktop => Some(instance::Role::Desktop),
            Self::Serve { .. } => Some(instance::Role::Serve),
            _ => None,
        }
    }
    /// The name for the log, without arguments.
    fn name(&self) -> &'static str {
        match self {
            #[cfg(feature = "desktop")]
            Self::Desktop => "desktop",
            Self::Serve { .. } => "serve",
            Self::Mcp { .. } => "mcp",
            Self::Import { .. } => "import",
            Self::Hosts => "hosts",
            Self::Diagnostics { .. } => "diagnostics",
            Self::Sync { .. } => "sync",
        }
    }
}
#[derive(Clone)]
struct App {
    /// Host keys come from --known-hosts, so the page cannot forget them.
    known_hosts_file: bool,
    account: account::Manager,
    store: Store,
    authority: String,
    started: std::time::Instant,
    db: PathBuf,
    ai: Arc<ai::Manager>,
    terminal: Arc<terminal_gateway::TerminalState>,
    network: network::Manager,
    docker: docker::Manager,
    projects: projects::Manager,
    ssh: ssh::Engine,
    files: files::Manager,
    stats: stats::Manager,
    /// What starts this run again, for the page to show.
    command: Option<String>,
    streams: streams::Gateway,
    downloads: streams::Downloads,
}
/// The switches of this run, as the stream layer asks for them.
fn switches(
    terminal: bool,
    docker: bool,
    projects: bool,
) -> impl Fn(streams::Access) -> bool + Send + Sync + 'static {
    move |access| match access {
        streams::Access::Terminal => terminal,
        streams::Access::Docker => docker,
        streams::Access::Projects => projects,
    }
}
struct Ai {
    key: String,
    base: String,
    model: String,
    client: reqwest::Client,
}
fn db_path() -> PathBuf {
    if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(p).join("rs-termix/hosts.sqlite3")
    } else if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(p).join("rs-termix/hosts.sqlite3")
    } else {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
            .join(".local/share/rs-termix/hosts.sqlite3")
    }
}
fn ai_config() -> Result<Option<Ai>> {
    let Ok(key) = std::env::var("RS_TERMIX_AI_API_KEY") else {
        return Ok(None);
    };
    if key.trim().is_empty() {
        return Ok(None);
    }
    let base = std::env::var("RS_TERMIX_AI_BASE_URL")
        .unwrap_or_else(|_| "https://api.deepseek.com".into());
    let model = std::env::var("RS_TERMIX_AI_MODEL").unwrap_or_else(|_| "deepseek-flash".into());
    make_ai(key, base, model).map(Some)
}
fn make_ai(key: String, base: String, model: String) -> Result<Ai> {
    if key.trim().is_empty()
        || key.len() > 8192
        || key.chars().any(char::is_control)
        || model.trim().is_empty()
        || model.len() > 256
        || model.chars().any(char::is_control)
    {
        bail!("Check the API key and model")
    }
    let url = reqwest::Url::parse(&base).context("AI base URL must be a valid HTTPS URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("AI base URL must be HTTPS without credentials, query or fragment")
    }
    Ok(Ai {
        key,
        base: base.trim_end_matches('/').into(),
        model,
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(60))
            .build()?,
    })
}
async fn import_bytes(path: PathBuf) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > 16 * 1024 * 1024 {
        bail!("Import exceeds 16 MiB")
    }
    Ok(bytes)
}

fn main() -> Result<()> {
    // SCM needs its dispatcher on the process entry thread, before Tokio.
    #[cfg(windows)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--vpn-service")
    {
        anyhow::ensure!(
            std::env::args_os().len() == 2,
            "Invalid VPN service request."
        );
        return network::service_main();
    }
    #[cfg(windows)]
    diagnostics::console::attach_parent();
    finish(run)
}

/// Exit with the panic status only after `run` has returned and so dropped its
/// runtime. Dropping it stops the tasks that own `kill_on_drop` children.
fn finish(run: impl FnOnce() -> Result<()>) -> Result<()> {
    let result = run();
    if diagnostics::crashed() {
        // Connections are closed. Do not wait for anything else.
        std::process::exit(101);
    }
    result
}

#[tokio::main(worker_threads = 2)]
async fn run() -> Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--vpn-service")
    {
        anyhow::ensure!(
            std::env::args_os().len() == 2,
            "Invalid VPN service request."
        );
        return network::service_main().await;
    }
    // The one-shot system helper has no catalog, web listener, shell or keyring.
    // Dispatch before parsing normal CLI options or reading the user's configuration.
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--vpn-tunnel-helper")
    {
        let mut args = std::env::args_os().skip(2);
        if let (Some(id), None) = (args.next(), args.next())
            && let Some(id) = id.to_str()
        {
            return network::tunnel_helper(id)
                .await
                .map_err(|_| anyhow::anyhow!("VPN helper stopped."));
        }
        bail!("Invalid VPN helper request.");
    }
    let cli = Cli::parse();
    if cli.check_vpn {
        println!("{}", network::check_installation().await?);
        return Ok(());
    }
    #[cfg(feature = "desktop")]
    let desktop = matches!(cli.command, None | Some(Command::Desktop));
    #[cfg(not(feature = "desktop"))]
    let desktop = false;
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    if desktop {
        desktop::prefetch();
    }
    let path = cli.db.clone().unwrap_or_else(db_path);
    diagnostics::init(&path, cli.verbose);
    let result = execute(cli, path).await;
    match &result {
        Ok(()) => log::info!("stopped"),
        Err(e) => diagnostics::fatal(e, desktop),
    }
    result
}

async fn execute(cli: Cli, path: PathBuf) -> Result<()> {
    // Kept for `restart_command`, before the options are used up.
    let given = cli.clone();
    let command = match cli.command {
        Some(c) => c,
        #[cfg(feature = "desktop")]
        None => Command::Desktop,
        #[cfg(not(feature = "desktop"))]
        None => bail!("Specify a command, for example serve --enable-terminal"),
    };
    log::info!(
        "rs-termix {} starting {} on {} {}, process {}",
        env!("CARGO_PKG_VERSION"),
        command.name(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id()
    );
    log::info!("data directory: {}", diagnostics::data_dir(&path).display());
    // Works without a usable catalog, which can be the reason for the report.
    if let Command::Diagnostics { output } = command {
        let report = diagnostics::report(&path).await;
        match output {
            Some(file) => {
                use std::io::Write;
                diagnostics::private_file()
                    .write(true)
                    .create_new(true)
                    .open(&file)
                    .and_then(|mut f| f.write_all(report.as_bytes()))
                    .with_context(|| {
                        format!("Could not create a new file at {}", file.display())
                    })?;
                println!("Diagnostics written to {}", file.display());
            }
            None => print!("{report}"),
        }
        return Ok(());
    }
    // Taken before the options are used up.
    let program = std::env::args_os()
        .next()
        .unwrap_or_else(|| "rs-termix".into());
    let engine = cli.ssh_engine.as_deref().map(|name| match name {
        "system" => ssh::EngineChoice::System,
        _ => ssh::EngineChoice::Builtin,
    });
    let known_hosts_file = cli.known_hosts.is_some();
    ssh::configure(cli.identity_file.clone(), cli.known_hosts.clone(), engine)?;
    terminal::configure(cli.identity_file, cli.known_hosts)?;
    let read_only = matches!(command, Command::Mcp { .. }) && path.try_exists()?;
    if !read_only && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent).await?;
    }
    // Held until this process ends.
    let instance = match command.role() {
        None => None,
        Some(role) => match lock(&path, role).await? {
            Some(instance) => Some(instance),
            None => return Ok(()),
        },
    };
    let store = if read_only {
        Store::open_read_only(&path).await?
    } else {
        Store::open(&path).await?
    };
    log::info!("catalog opened");
    match command {
        #[cfg(feature = "desktop")]
        Command::Desktop => {
            let instance = instance.expect("a desktop has the lock");
            desktop::run(store, path, instance).await?;
        }
        Command::Serve {
            port,
            enable_terminal,
            enable_vpn,
            enable_docker,
            enable_projects,
            enable_sync,
            enable_ai_runners,
        } => {
            let listener =
                tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
            let port = listener.local_addr()?.port();
            let engine = ssh::Engine::new(store.clone(), &path);
            let network = network::Manager::new(&path, enable_terminal, enable_vpn)
                .with_engine(engine.clone());
            let app = App {
                known_hosts_file,
                account: account::Manager::new(store.clone(), &path, enable_sync),
                projects: projects::Manager::new(&path, store.clone(), enable_projects),
                store,
                authority: format!("127.0.0.1:{port}"),
                started: std::time::Instant::now(),
                db: path.clone(),
                ai: Arc::new(ai::Manager::new(&path, enable_ai_runners)?),
                terminal: Arc::new(terminal_gateway::TerminalState::new(
                    enable_terminal,
                    engine.clone(),
                )),
                network: network.clone(),
                docker: docker::Manager::new(&path, enable_docker).with_engine(engine.clone()),
                ssh: engine.clone(),
                files: files::Manager::new(engine.clone()),
                stats: stats::Manager::new(engine.clone()),
                command: restart_command(&program, &given, port),
                streams: streams::Gateway::new(switches(
                    enable_terminal,
                    enable_docker,
                    enable_projects,
                )),
                downloads: streams::Downloads::new(switches(
                    enable_terminal,
                    enable_docker,
                    enable_projects,
                )),
            };
            // The printed URL carries the access token. Log only the address.
            log::info!(
                "listening on {} (terminal {enable_terminal}, vpn {enable_vpn}, docker {enable_docker}, projects {enable_projects}, sync {enable_sync}, ai runners {enable_ai_runners})",
                app.authority
            );
            eprintln!(
                "rs-termix listening at http://127.0.0.1:{port}{}",
                app.terminal.fragment()
            );
            network.watch_sleep();
            let launch = (network.clone(), app.store.clone());
            tokio::spawn(async move { launch.0.vpn_launch(&launch.1).await });
            let sessions = network.clone();
            let connections = engine.clone();
            let downloads = app.downloads.clone();
            let (files, stats) = (app.files.clone(), app.stats.clone());
            let result = axum::serve(listener, router(app))
                .with_graceful_shutdown(async move {
                    shutdown_signal().await;
                    log::info!("shutdown requested");
                    // A download would hold the server open.
                    downloads.clear();
                    files.shutdown().await;
                    stats.shutdown().await;
                    // Stop forwarding even if an HTTP request is still draining.
                    sessions.shutdown().await;
                    // Also cancels open questions, which would hold requests.
                    connections.shutdown().await;
                })
                .await;
            network.shutdown().await;
            engine.shutdown().await;
            drop(instance);
            result?;
        }
        Command::Hosts => println!(
            "{}",
            serde_json::to_string_pretty(&store.list_hosts().await?)?
        ),
        Command::Import {
            file,
            apply,
            include_keys,
        } => {
            let bytes = import_bytes(file).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &identity::import_termix(&store, &bytes, apply, include_keys).await?
                )?
            );
        }
        Command::Mcp { summary_only } => mcp(store, summary_only).await?,
        Command::Sync {
            repo,
            apply,
            workspace,
        } => {
            let summary = github_sync::run(&store, &repo, apply, workspace).await?;
            println!("{summary}");
        }
        Command::Diagnostics { .. } => unreachable!("handled before opening the catalog"),
    }
    Ok(())
}
/// One runtime per database. None: another desktop showed its window instead.
async fn lock(db: &std::path::Path, role: instance::Role) -> Result<Option<instance::Instance>> {
    let held = match instance::acquire(db, role).await {
        Ok(Ok(instance)) => {
            // What a killed process left behind, now that no other one can use it.
            network::sweep(db);
            return Ok(Some(instance));
        }
        Ok(Err(held)) => held,
        Err(error) => {
            return Err(error).with_context(|| format!("Could not lock {}", db.display()));
        }
    };
    let Some(text) = held.message(role) else {
        log::info!("the window of the running rs-termix was shown");
        return Ok(None);
    };
    // Windows shows the error of `main` in a dialog.
    #[cfg(all(feature = "desktop", not(windows)))]
    if role == instance::Role::Desktop {
        desktop::show_error(text);
    }
    bail!(text)
}
async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn router(app: App) -> Router {
    let router = Router::new()
        .route("/api/runtime", get(runtime_info))
        .route("/api/status", get(status))
        .route("/api/diagnostics", get(diagnostics_bundle))
        .route(
            "/api/hosts",
            get(hosts)
                .post(add_host)
                .layer(DefaultBodyLimit::max(192 * 1024)),
        )
        .route(
            "/api/hosts/{id}",
            axum::routing::put(update_host)
                .delete(delete_host)
                .layer(DefaultBodyLimit::max(192 * 1024)),
        )
        .route(
            "/api/terminal-ticket",
            post(terminal_gateway::ticket).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route(
            "/api/scripts",
            post(scripts::handle).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/api/terminal/{id}", get(terminal_gateway::upgrade))
        .route(
            "/api/network",
            // An imported VPN profile comes with its certificates and keys.
            post(network::handle).layer(DefaultBodyLimit::max(512 * 1024)),
        )
        .route("/api/import/termix", post(import))
        .route(
            "/api/layouts",
            get(layouts)
                .post(change_layout)
                .layer(DefaultBodyLimit::max(132 * 1024)),
        )
        .route(
            "/api/ai",
            post(ai::chat).layer(DefaultBodyLimit::max(100 * 1024)),
        )
        .route("/api/ai/context", get(ai::context))
        .route("/api/ai/mcp", get(ai::config))
        .route(
            "/api/sync",
            post(account::handle).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/api/ssh",
            post(ssh_request).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        // Each feature has its own routes and body limits.
        .merge(files::routes())
        .merge(docker::routes())
        .merge(projects::routes())
        .merge(stats::routes())
        .merge(streams::routes())
        .fallback(static_asset);
    router
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}
fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"error":message.into()}))).into_response()
}
async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    if host != Some(app.authority.as_str()) {
        return error(
            StatusCode::FORBIDDEN,
            "Use the exact 127.0.0.1 URL printed by rs-termix",
        );
    }
    if let Some(origin) = req.headers().get(header::ORIGIN)
        && origin.to_str().ok() != Some(format!("http://{}", app.authority).as_str())
    {
        return error(StatusCode::FORBIDDEN, "Cross-origin requests are forbidden");
    }
    if req
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|h| h == "cross-site")
    {
        return error(StatusCode::FORBIDDEN, "Cross-site requests are forbidden");
    }
    if !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) {
        let json = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
            });
        if !json
            && req
                .headers()
                .get("x-rs-termix-request")
                .and_then(|h| h.to_str().ok())
                != Some("1")
        {
            return error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Use application/json or X-Rs-Termix-Request: 1",
            );
        }
    }
    // A WebSocket and a link cannot send the token. They take a ticket instead.
    let ticketed = ["/api/terminal/", "/api/stream/", "/api/files/download/"]
        .iter()
        .any(|prefix| req.uri().path().starts_with(prefix));
    if req.uri().path().starts_with("/api/") && !ticketed && !app.terminal.authorized(req.headers())
    {
        return error(
            StatusCode::UNAUTHORIZED,
            "Open the startup URL containing the authorization fragment",
        );
    }
    let api = req.uri().path().starts_with("/api/");
    let mut response = next.run(req).await;
    if (response.status().is_client_error() || response.status().is_server_error())
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .is_none_or(|h| !h.starts_with("application/json"))
    {
        response = error(
            response.status(),
            match response.status() {
                StatusCode::PAYLOAD_TOO_LARGE => {
                    "Request exceeds the size limit for this operation"
                }
                StatusCode::BAD_REQUEST => "Invalid request parameters or body",
                _ => "Request could not be completed",
            },
        );
    }

    if api {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    }
    response
        .headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    response.headers_mut().insert("content-security-policy","default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'".parse().unwrap());
    response
}
async fn runtime_info(State(app): State<App>) -> Response {
    let providers = app.ai.providers();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptimeSeconds": app.started.elapsed().as_secs(),
        "terminalEnabled": app.terminal.enabled(),
        "dockerEnabled": app.docker.enabled,
        "projectsEnabled": app.projects.enabled,
        "syncEnabled": app.account.enabled,
        "keyringAvailable": credentials::available().await,
        "knownHostsFile": app.known_hosts_file,
        "command": app.command,
        // The POSIX form needs no name; on Windows only one shell reads it.
        "commandShell": cfg!(windows).then_some("PowerShell"),
        "aiConfigured": providers.iter().any(|p|p.enabled),
        "aiProviders": providers,
    }))
    .into_response()
}
/// The command that starts this `serve` run again, shell-quoted, for the page
/// to show. It is built from the parsed options, so nothing else can get into
/// it: no access token and no environment value. The patterns below name every
/// option, so that a new one does not compile until it is handled here.
/// None: a word cannot be written on a command line.
fn restart_command(program: &OsStr, given: &Cli, port: u16) -> Option<String> {
    let Cli {
        check_vpn: _,
        db,
        identity_file,
        known_hosts,
        ssh_engine,
        verbose,
        command,
    } = given;
    let Some(Command::Serve {
        port: _,
        enable_terminal,
        enable_vpn,
        enable_docker,
        enable_projects,
        enable_sync,
        enable_ai_runners,
    }) = command
    else {
        return None;
    };
    let mut words: Vec<OsString> = vec![program.into()];
    let mut option = |name: &str, value: &OsStr| {
        // A value that starts with a dash would be read as an option.
        if value.as_encoded_bytes().starts_with(b"-") {
            let mut word = OsString::from(format!("{name}="));
            word.push(value);
            words.push(word);
        } else {
            words.extend([name.into(), value.into()]);
        }
    };
    for (name, path) in [
        ("--db", db),
        ("--identity-file", identity_file),
        ("--known-hosts", known_hosts),
    ] {
        if let Some(path) = path {
            option(name, path.as_os_str());
        }
    }
    if let Some(engine) = ssh_engine {
        option("--ssh-engine", OsStr::new(engine));
    }
    if *verbose {
        words.push("--verbose".into());
    }
    words.extend(["serve".into(), "--port".into(), port.to_string().into()]);
    // Flags of `serve` come last: the page appends the one that is missing.
    let flags = [
        ("--enable-terminal", enable_terminal),
        ("--enable-vpn", enable_vpn),
        ("--enable-docker", enable_docker),
        ("--enable-projects", enable_projects),
        ("--enable-sync", enable_sync),
        ("--enable-ai-runners", enable_ai_runners),
    ];
    words.extend(flags.iter().filter(|(_, on)| **on).map(|(f, _)| f.into()));
    let words: Option<Vec<_>> = words
        .iter()
        .map(|word| {
            let word = word.to_str()?;
            (!word.chars().any(char::is_control)).then_some(word)
        })
        .collect();
    Some(command_line(&words?, cfg!(windows)))
}
/// The words as one line for a POSIX shell or, with `windows`, for PowerShell.
fn command_line(words: &[&str], windows: bool) -> String {
    let words: Vec<_> = words.iter().map(|word| quoted(word, windows)).collect();
    let line = words.join(" ");
    // PowerShell reads a quoted first word as a string unless `&` runs it.
    if windows && line.starts_with('\'') {
        format!("& {line}")
    } else {
        line
    }
}
/// One word for a POSIX shell or, with `windows`, for PowerShell.
fn quoted(word: &str, windows: bool) -> String {
    // PowerShell reads `a,b` as an array and `@` as its own syntax.
    let plain = |b: u8| {
        b.is_ascii_alphanumeric()
            || b"-_./:=+".contains(&b)
            || if windows {
                b == b'\\'
            } else {
                b",@".contains(&b)
            }
    };
    if !word.is_empty() && word.bytes().all(plain) {
        word.into()
    } else if windows {
        // Nothing expands between single quotes. PowerShell takes the curly
        // ones for quotes too, and each is doubled to stand for itself.
        let mut out = String::from("'");
        for c in word.chars() {
            out.push(c);
            if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                out.push(c);
            }
        }
        out.push('\'');
        out
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}
/// The same redacted text as `rs-termix diagnostics`.
async fn diagnostics_bundle(State(app): State<App>) -> String {
    diagnostics::report(&app.db).await
}
/// What the page polls: open questions and the active VPN. Reads no database.
async fn status(State(app): State<App>) -> Response {
    let mut status = ssh::http::questions(&app.ssh);
    app.network.vpn_polled();
    status["vpn"] = json!(*app.network.vpn_status().borrow());
    Json(status).into_response()
}
async fn ssh_request(State(app): State<App>, body: Bytes) -> Response {
    let access = ssh::http::Access {
        terminals: app.terminal.enabled(),
        docker: app.docker.enabled,
    };
    ssh::http::handle(&app.ssh, access, &body).await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct HostView {
    #[serde(flatten)]
    host: rs_termix_core::Host,
    has_private_key: bool,
    saved_password: bool,
    saved_passphrase: bool,
    auth: ssh::AuthPreference,
    ssh_engine: ssh::EngineChoice,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<&'static str>,
}

// Credentials are write-only: never part of the domain object, ticket or
// clipboard export.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostInput {
    private_key: Option<String>,
    #[serde(default)]
    remove_private_key: bool,
    password: Option<String>,
    passphrase: Option<String>,
    #[serde(default)]
    remember: bool,
    /// Drop the password and passphrase held for this host, saved or not.
    #[serde(default)]
    forget_saved: bool,
    auth: Option<ssh::AuthPreference>,
    ssh_engine: Option<ssh::EngineChoice>,
    #[serde(flatten)]
    profile: NewHost,
}

/// A stored setting, as the engine reads it: unknown text is the default.
fn setting<T: serde::de::DeserializeOwned>(name: &str, default: T) -> T {
    serde_json::from_value(Value::String(name.into())).unwrap_or(default)
}
fn preference(value: &rs_termix_core::SshPreferences) -> (ssh::AuthPreference, ssh::EngineChoice) {
    (
        setting(&value.auth, ssh::AuthPreference::Auto),
        setting(&value.engine, ssh::EngineChoice::Builtin),
    )
}

async fn host_views(store: &Store) -> Result<Vec<HostView>> {
    let (hosts, keys, preferences, secrets) = tokio::try_join!(
        store.list_hosts(),
        store.private_key_hosts(),
        store.all_ssh_preferences(),
        store.ssh_secret_hosts(),
    )?;
    let saved = |id: &str, kind: &str| secrets.iter().any(|(h, k)| h == id && k == kind);
    Ok(hosts
        .into_iter()
        .map(|host| {
            let (auth, ssh_engine) =
                preference(&preferences.get(&host.id).cloned().unwrap_or_default());
            HostView {
                has_private_key: keys.contains(&host.id),
                saved_password: saved(&host.id, "password"),
                saved_passphrase: saved(&host.id, "passphrase"),
                auth,
                ssh_engine,
                notice: None,
                host,
            }
        })
        .collect())
}

async fn hosts(State(app): State<App>) -> Response {
    match host_views(&app.store).await {
        Ok(views) => Json(views).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not load hosts"),
    }
}
async fn add_host(State(app): State<App>, bytes: Bytes) -> Response {
    save_host(app, "", bytes).await
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum LayoutAction {
    Save {
        name: String,
        layout: rs_termix_core::Layout,
    },
    Import {
        name: String,
        layout: rs_termix_core::Layout,
    },
    Delete {
        name: String,
    },
}

// Serialize ratios directly as f32. An intermediate serde_json::Value widens
// 0.8 to 0.8000000119..., outside the browser's allowed divider range.
#[derive(serde::Serialize)]
struct LayoutList {
    layouts: std::collections::BTreeMap<String, rs_termix_core::Layout>,
}

async fn layouts(State(app): State<App>) -> Response {
    match app.store.list_layouts().await {
        Ok(layouts) => Json(LayoutList { layouts }).into_response(),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read saved layouts.",
        ),
    }
}

async fn change_layout(State(app): State<App>, bytes: Bytes) -> Response {
    let result = match serde_json::from_slice::<LayoutAction>(&bytes) {
        Ok(LayoutAction::Save { name, layout }) => app.store.save_layout(&name, &layout).await,
        Ok(LayoutAction::Import { name, layout }) => app.store.import_layout(&name, &layout).await,
        Ok(LayoutAction::Delete { name }) => app.store.delete_layout(&name).await,
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid layout request."),
    };
    match result {
        Ok(()) => layouts(State(app)).await,
        Err(_) => error(
            StatusCode::BAD_REQUEST,
            "Could not update layouts. Check the name, selected tabs and the limit of 32 layouts.",
        ),
    }
}
async fn save_host(app: App, id: &str, bytes: Bytes) -> Response {
    let input: HostInput = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        // The parser's message can quote the body, which can hold a password.
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid host JSON"),
    };
    drop(bytes);
    let secret = |value: Option<String>| value.map(zeroize::Zeroizing::new);
    let mut change = ssh::AuthChange {
        key: secret(input.private_key),
        remove_key: input.remove_private_key,
        passphrase: secret(input.passphrase),
        password: secret(input.password),
        remember: input.remember,
        preferences: None,
    };
    if input.auth.is_some() || input.ssh_engine.is_some() {
        let stored = if id.is_empty() {
            Default::default()
        } else {
            match app.store.ssh_preferences(id).await {
                Ok(value) => value,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Could not read the SSH settings of this host",
                    );
                }
            }
        };
        let (auth, engine) = preference(&stored);
        change.preferences = Some((
            input.auth.unwrap_or(auth),
            input.ssh_engine.unwrap_or(engine),
        ));
    }
    let forget_saved = input.forget_saved;
    let mut saved = match app.ssh.save_host(Some(id), input.profile, change).await {
        Ok(v) => v,
        Err(e) => {
            return match e.downcast_ref::<ssh::SshError>() {
                Some(e) => ssh::http::failure(StatusCode::BAD_REQUEST, e),
                None => error(StatusCode::BAD_REQUEST, e.to_string()),
            };
        }
    };
    let status = if id.is_empty() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    if forget_saved {
        for kind in [ssh::SecretKind::Password, ssh::SecretKind::Passphrase] {
            if app.ssh.forget_secret(&saved.host.id, kind).await.is_err() {
                saved.notice = Some("Saved. Could not remove the saved password or passphrase.");
            } else if kind == ssh::SecretKind::Password {
                saved.ssh.saved_password = false;
            } else {
                saved.ssh.saved_passphrase = false;
            }
        }
    }
    let view = HostView {
        host: saved.host,
        has_private_key: saved.ssh.has_private_key,
        saved_password: saved.ssh.saved_password,
        saved_passphrase: saved.ssh.saved_passphrase,
        auth: saved.ssh.auth,
        ssh_engine: saved.ssh.ssh_engine,
        notice: saved.notice,
    };
    (status, Json(view)).into_response()
}
#[derive(Deserialize)]
struct ImportQuery {
    #[serde(default)]
    include_keys: bool,
    #[serde(default)]
    apply: bool,
}
async fn import(
    State(app): State<App>,
    Query(query): Query<ImportQuery>,
    bytes: Bytes,
) -> Response {
    match identity::import_termix(&app.store, &bytes, query.apply, query.include_keys).await {
        Ok(v) => Json(v).into_response(),
        Err(reason) => {
            let message = match reason.to_string().as_str() {
                "Encrypted exports are unsupported; use a plaintext export" => {
                    "Encrypted exports are unsupported. Export unencrypted Termix JSON locally, then preview it again."
                }
                "Unsupported import format" => {
                    "Unsupported export format. Expected a Termix hosts array, hosts object, or userData.sshHosts array."
                }
                "Invalid import JSON" => "Invalid JSON. Select an unencrypted Termix JSON export.",
                "Import exceeds size limit" => "Import exceeds the 16 MiB limit.",
                _ => "Could not import this export. Check the JSON structure and profile fields.",
            };
            error(StatusCode::BAD_REQUEST, message)
        }
    }
}
async fn mcp(store: Store, summary_only: bool) -> Result<()> {
    use rmcp::ServiceExt;
    let service = mcp_server::Catalog {
        store,
        summary_only,
    }
    .serve(rmcp::transport::stdio())
    .await?;
    service.waiting().await?;
    Ok(())
}
mod mcp_server;
async fn static_asset(uri: axum::http::Uri) -> Response {
    let path = if uri.path() == "/" {
        "/index.html"
    } else {
        uri.path()
    };
    if path.starts_with("/api/") {
        return error(StatusCode::NOT_FOUND, "Unknown API route");
    }
    let Some((bytes, mime, size)) = assets::asset(path).or_else(|| {
        if path.contains('.') {
            None
        } else {
            assets::asset("/index.html")
        }
    }) else {
        return axum::response::Html("<!doctype html><title>rs-termix</title><h1>rs-termix is running</h1><p>Build apps/web, then rebuild rs-termix to embed the UI. API: /api/hosts.</p>").into_response();
    };
    match miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, size) {
        Ok(content) if content.len() == size => {
            ([(header::CONTENT_TYPE, mime)], content).into_response()
        }
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read embedded UI asset",
        ),
    }
}
async fn update_host(
    State(app): State<App>,
    axum::extract::Path(id): axum::extract::Path<String>,
    bytes: Bytes,
) -> Response {
    save_host(app, &id, bytes).await
}
async fn delete_host(
    State(app): State<App>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match app.store.delete_host(&id).await {
        Ok(true) => {
            app.ssh.host_removed(&id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => error(StatusCode::NOT_FOUND, "Host not found"),
        Err(_) => error(StatusCode::BAD_REQUEST, "Could not delete host"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tower::ServiceExt;
    pub(crate) async fn app() -> (Router, String, PathBuf) {
        app_enabled(false).await
    }
    pub(crate) async fn app_enabled(enabled: bool) -> (Router, String, PathBuf) {
        let path =
            std::env::temp_dir().join(format!("rs-termix-test-{}.sqlite", uuid::Uuid::new_v4()));
        app_at(path, enabled).await
    }
    async fn app_at(path: PathBuf, enabled: bool) -> (Router, String, PathBuf) {
        let (state, token) = state_at(&path, enabled).await;
        (router(state), token, path)
    }
    pub(crate) async fn state_at(path: &std::path::Path, enabled: bool) -> (App, String) {
        let store = Store::open(path).await.unwrap();
        let ssh = ssh::Engine::with_options(store.clone(), path, ssh::testing::options());
        let terminal = Arc::new(terminal_gateway::TerminalState::new(enabled, ssh.clone()));
        let token = terminal.fragment().trim_start_matches("#token=").to_owned();
        (
            App {
                known_hosts_file: false,
                account: account::Manager::new(store.clone(), path, false),
                projects: projects::Manager::new(path, store.clone(), false),
                store,
                authority: "127.0.0.1:4317".into(),
                started: std::time::Instant::now(),
                db: path.to_owned(),
                ai: Arc::new(ai::Manager::disabled(path)),
                network: network::Manager::new(path, enabled, false).with_engine(ssh.clone()),
                docker: docker::Manager::new(path, false).with_engine(ssh.clone()),
                terminal,
                files: files::Manager::new(ssh.clone()),
                stats: stats::Manager::new(ssh.clone()),
                command: None,
                ssh,
                streams: streams::Gateway::new(switches(enabled, false, false)),
                downloads: streams::Downloads::new(switches(enabled, false, false)),
            },
            token,
        )
    }
    pub(crate) async fn call(
        app: &Router,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4317")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    #[tokio::test]
    async fn named_layouts_use_the_authenticated_store_and_reject_extra_fields() {
        let (app, token, path) = app().await;
        let url = "/api/layouts";
        let layout = json!({"tabs":["dashboard","network"],"visible":[1,0],"split":0.6,
                            "cross":0.8,"stacked":true,"assistant":true});
        let save = json!({"action":"save","name":"Daily","layout":layout});
        for method in ["GET", "POST"] {
            assert_eq!(
                call(&app, "wrong", method, url, save.clone()).await.0,
                StatusCode::UNAUTHORIZED
            );
        }
        let mut invalid = save.clone();
        invalid["layout"]["command"] = json!("private");
        let mut duplicate = save.clone();
        duplicate["layout"]["visible"] = json!([0, 0]);
        for request in [
            invalid,
            duplicate,
            json!({"action":"delete","name":"Daily","draft":"private"}),
        ] {
            let (status, body) = call(&app, &token, "POST", url, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!body.to_string().contains("private"));
        }
        assert_eq!(
            call(&app, &token, "GET", url, Value::Null).await.1,
            json!({"layouts":{}})
        );
        assert_eq!(
            call(&app, &token, "POST", url, save.clone()).await.1["layouts"]["Daily"],
            layout
        );
        let mut import = save;
        import["action"] = json!("import");
        import["layout"]["assistant"] = json!(false);
        assert_eq!(
            call(&app, &token, "POST", url, import).await.1["layouts"]["Daily"],
            layout
        );
        let store = Store::open(&path).await.unwrap();
        assert!(store.load_layout("Daily").await.unwrap().assistant);
        let deleted = call(
            &app,
            &token,
            "POST",
            url,
            json!({"action":"delete","name":"Daily"}),
        )
        .await;
        assert_eq!(deleted.1, json!({"layouts":{}}));
        assert!(store.layout_names().await.unwrap().is_empty());
        drop(store);
        drop(app);
        let _ = std::fs::remove_file(path);
    }
    #[tokio::test]
    async fn assistant_uses_only_authorized_explicit_requests() {
        let (app, token, path) = app_enabled(true).await;
        for url in [
            "/api/ai/context",
            "/api/ai/mcp?client=codex&summaryOnly=true",
        ] {
            assert_eq!(
                call(&app, "wrong", "GET", url, Value::Null).await.0,
                StatusCode::UNAUTHORIZED
            );
        }
        let runtime = call(&app, &token, "GET", "/api/runtime", Value::Null)
            .await
            .1;
        assert_eq!(runtime["aiConfigured"], false);
        let providers = runtime["aiProviders"].as_array().unwrap();
        assert_eq!(providers.len(), 4);
        assert!(providers.iter().all(|p| p["enabled"] == false));
        let url = "/api/ai";
        for provider in ["codex", "claude"] {
            let body = json!({"message":"approved prompt","provider":provider});
            assert_eq!(
                call(&app, "wrong", "POST", url, body.clone()).await.0,
                StatusCode::UNAUTHORIZED
            );
            let (status, error) = call(&app, &token, "POST", url, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(
                error["error"]
                    .as_str()
                    .unwrap()
                    .contains("--enable-ai-runners")
            );
        }
        for body in [
            json!({"message":" ","provider":"deepseek"}),
            json!({"message":"界".repeat(5400),"provider":"api"}),
            json!({"message":"prompt","provider":"custom-executable"}),
            json!({"message":"prompt","provider":"claude","args":["untrusted"]}),
            json!({"message":"prompt","provider":"deepseek","endpoint":"https://invalid.test"}),
            json!({"message":"prompt","provider":"codex","key":"private-fixture"}),
        ] {
            let (status, error) = call(&app, &token, "POST", url, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!error.to_string().contains("private-fixture"));
        }
        assert_eq!(
            call(
                &app,
                &token,
                "POST",
                url,
                json!({"message":"hi","provider":"deepseek"})
            )
            .await
            .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let host = json!({"name":"Secret label","address":"private.example","port":22,"username":"private-user"});
        assert_eq!(
            call(&app, &token, "POST", "/api/hosts", host).await.0,
            StatusCode::CREATED
        );
        let (status, counts) = call(&app, &token, "GET", "/api/ai/context", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let text = counts["text"].as_str().unwrap();
        assert!(
            text.contains("\"hosts\":1") && !text.contains("private") && !text.contains("Secret")
        );
        for client in ["claude", "codex"] {
            for scope in [true, false] {
                let url = format!("/api/ai/mcp?client={client}&summaryOnly={scope}");
                let (status, value) = call(&app, &token, "GET", &url, Value::Null).await;
                assert_eq!(status, StatusCode::OK);
                let config = value["config"].as_str().unwrap();
                assert_eq!(config.contains("--summary-only"), scope);
                assert!(config.contains(path.file_name().unwrap().to_str().unwrap()));
                assert!(!config.contains(&token));
                if client == "claude" {
                    let json: Value = serde_json::from_str(config).unwrap();
                    assert_eq!(json["mcpServers"]["rs-termix"]["args"][2], "mcp");
                } else {
                    assert!(config.starts_with("[mcp_servers.rs-termix]"));
                }
            }
        }
        for query in [
            "client=codex",
            "client=codex&summaryOnly=error",
            "client=remote&summaryOnly=true",
            "client=claude&summaryOnly=true&db=other",
        ] {
            assert_eq!(
                call(
                    &app,
                    &token,
                    "GET",
                    &format!("/api/ai/mcp?{query}"),
                    Value::Null
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }
    #[tokio::test]
    async fn account_requires_runtime_permission_and_authentication() {
        let (app, token, path) = app_enabled(true).await;
        let body = json!({"action":"status"});
        assert_eq!(
            call(&app, "wrong", "POST", "/api/sync", body.clone())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&app, &token, "POST", "/api/sync", body).await.0,
            StatusCode::FORBIDDEN
        );
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn network_requires_authentication_and_separate_launch_permissions() {
        let (app, token, path) = app().await;
        let url = "/api/network";
        let (status, _) = call(&app, "wrong", "POST", url, json!({"action":"list"})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = call(&app,&token,"POST",url,json!({
            "action":"save","spec":{"name":"test","kind":"openconnect","gateway":"vpn.example.invalid",
                "password":"do-not-reflect","protocol":"gp"}
        })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("do-not-reflect"));
        let (status, listing) = call(&app,&token,"POST",url,json!({
            "action":"save","spec":{"name":"test","kind":"openconnect","gateway":"vpn.example.invalid","protocol":"gp"}
        })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing["keyringAvailable"], false);
        assert_eq!(listing["tunnelsEnabled"], false);
        let row = &listing["rows"][0];
        assert_eq!(row["state"], "stopped");
        assert_eq!(row["canStart"], false);
        let (id, revision) = (&row["profile"]["id"], &row["profile"]["revision"]);
        let save = json!({"action":"saveVpn","remember":false,"connect":false,"spec":{
            "name":"","kind":"openconnect","gateway":"vpn.example.invalid","protocol":"gp",
            "username":"fixture"}});
        let file = json!({"file":{"name":"a.ovpn","text":"remote a"}});
        // Every action and field that acts, through the router.
        let mut acting = vec![
            json!({"action":"connect","id":id,"revision":revision}),
            json!({"action":"connect","id":id,"revision":revision,"password":"do-not-reflect"}),
            json!({"action":"desktopSignIn","id":id,"revision":revision}),
            json!({"action":"vpnOptions","id":id,"reconnect":true,"onLaunch":true}),
            json!({"action":"addVpnFile","id":id,"revision":revision,"import":file}),
        ];
        for (field, value) in [
            ("connect", json!(true)),
            ("remember", json!(true)),
            ("password", json!("do-not-reflect")),
            ("passphrase", json!("do-not-reflect")),
        ] {
            let mut request = save.clone();
            request[field] = value;
            acting.push(request);
        }
        for request in acting {
            let (status, denied) = call(&app, &token, "POST", url, request.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{request}");
            assert!(denied["error"].as_str().unwrap().contains("--enable-vpn"));
            assert!(!denied.to_string().contains("do-not-reflect"));
        }
        // What older pages sent is no request any more.
        for action in ["connectVpn", "connectSavedVpn", "forgetVpn", "trust"] {
            let request = json!({"action":action,"id":id,"revision":revision,
                "password":"do-not-reflect"});
            let (status, error) = call(&app, &token, "POST", url, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{action}");
            assert!(!error.to_string().contains("do-not-reflect"));
        }
        // A VPN is not started like a tunnel.
        let (status, _) = call(
            &app,
            &token,
            "POST",
            url,
            json!({"action":"start","id":id,"revision":revision,"review":row["review"]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, after) = call(&app, &token, "POST", url, json!({"action":"list"})).await;
        assert_eq!(after["rows"], listing["rows"]);
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn only_a_desktop_and_a_server_need_the_database_for_themselves() {
        let role = |args: &[&str]| {
            let args = std::iter::once("rs-termix").chain(args.iter().copied());
            Cli::parse_from(args).command.and_then(|c| c.role())
        };
        #[cfg(feature = "desktop")]
        assert_eq!(role(&["desktop"]), Some(instance::Role::Desktop));
        assert_eq!(
            role(&["serve", "--enable-vpn"]),
            Some(instance::Role::Serve)
        );
        for other in [
            &["mcp"][..],
            &["hosts"],
            &["diagnostics"],
            &["import", "file.json"],
            &["sync", "owner/repo"],
        ] {
            assert_eq!(role(other), None, "{other:?}");
        }
    }
    #[tokio::test]
    async fn a_second_server_does_not_open_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("new/hosts.sqlite3");
        std::fs::create_dir(dir.path().join("new")).unwrap();
        let first = lock(&db, instance::Role::Serve).await.unwrap();
        assert!(first.is_some());
        let error = lock(&db, instance::Role::Serve).await.err().unwrap();
        let text = instance::Held::Unresponsive.message(instance::Role::Serve);
        assert_eq!(Some(error.to_string().as_str()), text);
        assert!(!db.exists());
        drop(first);
        assert!(lock(&db, instance::Role::Serve).await.unwrap().is_some());
        let missing = lock(&dir.path().join("no/db"), instance::Role::Serve).await;
        assert!(
            missing
                .err()
                .unwrap()
                .to_string()
                .contains("Could not lock")
        );
    }
    #[tokio::test]
    async fn the_status_names_the_vpn_that_connects_on_launch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let (mut state, token) = state_at(&path, false).await;
        state.network = network::Manager::new(&path, false, true).with_engine(state.ssh.clone());
        let (network, store) = (state.network.clone(), state.store.clone());
        let app = router(state);
        network.vpn_launch(&store).await;
        let read = async || {
            let (status, body) = call(&app, &token, "GET", "/api/status", Value::Null).await;
            assert_eq!(status, StatusCode::OK);
            body["vpn"].clone()
        };
        assert_eq!(read().await, Value::Null);
        // An OpenVPN profile says that it needs a password. An OpenConnect server would have
        // to be asked.
        let spec = serde_json::from_value(json!({
            "name": "Office", "kind": "openvpn", "username": "tester",
            "openvpn": {
                "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
                "needs": ["ca"], "password": true, "routing": "all",
                "options": {"remote-cert-tls": "server"}
            }
        }));
        let profile = store.save_network_profile(None, spec.unwrap()).await;
        let id = profile.unwrap().id;
        store.set_vpn_options(&id, true, true).await.unwrap();
        // Silent: without a saved password it does not contact the server.
        network.vpn_launch(&store).await;
        let ended = network.vpn_status();
        let ended = async move {
            let mut status = ended;
            let _ = status
                .wait_for(|s| s.as_ref().is_some_and(|s| !s.active()))
                .await;
        };
        let limit = std::time::Duration::from_secs(10);
        tokio::time::timeout(limit, ended).await.unwrap();
        let vpn = read().await;
        assert_eq!(
            (&vpn["id"], &vpn["name"], &vpn["stage"]),
            (&json!(id), &json!("Office"), &json!("needs-sign-in"))
        );
        assert_eq!(vpn["error"]["code"], "needs-sign-in");
        assert_eq!(
            (&vpn["asking"], &vpn["bytesIn"]),
            (&json!(false), &Value::Null)
        );
        network.shutdown().await;
    }
    #[tokio::test]
    async fn status_is_authorized_and_lists_open_questions() {
        let (app, token, path) = app().await;
        let url = "/api/status";
        let (status, _) = call(&app, "wrong", "GET", url, Value::Null).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = call(&app, &token, "GET", url, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"generation": 0, "prompts": [], "vpn": null}));
        drop(app);
        let _ = std::fs::remove_file(path);

        let dir = tempfile::tempdir().unwrap();
        let (state, token) = state_at(&dir.path().join("test.sqlite"), true).await;
        let ssh = state.ssh.clone();
        let app = router(state);
        let subject = ssh::Subject {
            host_id: None,
            profile_id: Some("office".into()),
            target: "Office".into(),
        };
        let kind = ssh::PromptKind::Password {
            retry: false,
            can_remember: true,
        };
        let question = ssh
            .prompts()
            .ask_about(subject, ssh::Purpose::Vpn, kind, None);
        let page = async {
            let (_, open) = call(&app, &token, "GET", url, Value::Null).await;
            let prompts = open["prompts"].as_array().unwrap();
            assert_eq!(prompts.len(), 1);
            assert_eq!(prompts[0]["profileId"], "office");
            assert_eq!(prompts[0]["purpose"], "vpn");
            assert_eq!(prompts[0]["kind"], "password");
            assert_ne!(open["generation"], 0);
            let answer = json!({"action": "answer", "id": prompts[0]["id"],
                "answer": {"type": "secret", "value": "do-not-reflect"}});
            let (status, _) = call(&app, &token, "POST", "/api/ssh", answer).await;
            assert_eq!(status, StatusCode::OK);
            let (_, after) = call(&app, &token, "GET", url, Value::Null).await;
            assert_eq!(after["prompts"], json!([]));
            assert_ne!(after["generation"], open["generation"]);
            assert!(!after.to_string().contains("do-not-reflect"));
        };
        // The question is asked first: join polls in this order.
        let (answer, ()) = tokio::join!(question, page);
        assert!(matches!(answer, Ok(ssh::Answer::Secret { .. })));
    }

    #[tokio::test]
    async fn only_network_requests_may_carry_certificates() {
        let (app, token, path) = app().await;
        let padded = |size: usize| {
            let empty = json!({"action": "list", "pad": ""}).to_string().len();
            json!({"action": "list", "pad": "x".repeat(size - empty)})
        };
        let limit = 512 * 1024;
        for (url, size, expected) in [
            ("/api/network", limit, StatusCode::OK),
            ("/api/network", limit + 1, StatusCode::PAYLOAD_TOO_LARGE),
            ("/api/ssh", 16 * 1024 + 1, StatusCode::PAYLOAD_TOO_LARGE),
            ("/api/docker", 16 * 1024 + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let (status, _) = call(&app, &token, "POST", url, padded(size)).await;
            assert_eq!(status, expected, "{url} {size}");
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn network_rejects_stale_review_and_retargeted_ssh_host() {
        let (app, token, path) = app_enabled(true).await;
        let url = "/api/network";
        let mut host = json!({"name":"Test","username":"demo","address":"ssh.invalid","port":2222,"folder":"","tags":[],"pinned":false});
        let (_, saved) = call(&app, &token, "POST", "/api/hosts", host.clone()).await;
        let spec = json!({"kind":"remote","name":"Reverse","listenPort":9080,"target":"localhost","targetPort":8080,
            "host":{"id":saved["id"],"address":saved["address"],"port":saved["port"],"username":saved["username"]}});
        let (status, listing) = call(
            &app,
            &token,
            "POST",
            url,
            json!({"action":"save","spec":spec}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let row = &listing["rows"][0];
        assert_eq!(row["canStart"], true);
        assert!(row["review"].as_str().unwrap().contains("GatewayPorts"));
        let mut request = json!({"action":"start","id":row["profile"]["id"],"revision":row["profile"]["revision"],"review":"wrong"});
        let (status, _) = call(&app, &token, "POST", url, request.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        request["review"] = row["review"].clone();
        host["address"] = json!("changed.invalid");
        let (status, _) = call(
            &app,
            &token,
            "PUT",
            &format!("/api/hosts/{}", saved["id"].as_str().unwrap()),
            host,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, error) = call(&app, &token, "POST", url, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("destination changed")
        );
        let (_, updated) = call(&app, &token, "POST", url, json!({"action":"list"})).await;
        assert_eq!(updated["rows"][0]["canStart"], false);
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn runtime_information_is_authenticated_and_true() {
        let (app, token, path) = app().await;
        assert_eq!(
            call(&app, "wrong", "GET", "/api/runtime", Value::Null)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, info) = call(&app, &token, "GET", "/api/runtime", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(info["terminalEnabled"], false);
        assert_eq!(info["dockerEnabled"], false);
        assert_eq!(info["projectsEnabled"], false);
        assert_eq!(info["syncEnabled"], false);
        assert_eq!(info["aiConfigured"], false);
        assert!(info["uptimeSeconds"].is_u64());
        assert_eq!(info["aiProviders"].as_array().unwrap().len(), 4);
        assert!(info["keyringAvailable"].is_boolean());
        assert_eq!(info["knownHostsFile"], false);
        assert_eq!(info["commandShell"].is_string(), cfg!(windows));
        assert_eq!(info.as_object().unwrap().len(), 12);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn diagnostics_export_is_authenticated_redacted_text() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        std::fs::write(logs.join("rs-termix.log"), "kept\npassword=hunter2\n").unwrap();
        let (app, token, _) = app_at(root.path().join("hosts.sqlite3"), false).await;
        let url = "/api/diagnostics";
        let (status, body) = call(&app, "wrong", "GET", url, Value::Null).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(!body.to_string().contains("kept"));
        assert_eq!(
            call(&app, &token, "POST", url, Value::Null).await.0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        let request = axum::http::Request::builder()
            .uri(url)
            .header("host", "127.0.0.1:4317")
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"],
            "text/plain; charset=utf-8"
        );
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.starts_with("rs-termix diagnostics\n"), "{text}");
        assert!(
            text.contains("[log]\nkept\npassword=[redacted]\n"),
            "{text}"
        );
        assert!(!text.contains("hunter2") && !text.contains(&token));
    }
    // The logger and signal handlers are process-wide, so `serve` runs in a
    // child test process.
    #[cfg(unix)]
    #[test]
    fn serve_token_never_reaches_the_log() {
        use std::io::{BufRead as _, Read as _, Write as _};
        use std::process::{Command as Process, Stdio};
        const CHILD: &str = "RS_TERMIX_TEST_SERVE_DB";
        if let Some(db) = std::env::var_os(CHILD) {
            let db = PathBuf::from(db);
            diagnostics::init(&db, true);
            let cli = Cli::parse_from(["rs-termix", "serve", "--port", "0"]);
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(execute(cli, db))
                .unwrap();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut child = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::serve_token_never_reaches_the_log",
                "--nocapture",
            ])
            .env(CHILD, root.path().join("hosts.sqlite3"))
            .env("RS_TERMIX_LOG", "trace")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        let url = loop {
            line.clear();
            assert!(stderr.read_line(&mut line).unwrap() > 0, "serve stopped");
            if let Some((_, url)) = line.split_once("listening at http://") {
                break url.trim().to_owned();
            }
        };
        let (authority, token) = url.split_once("#token=").unwrap();
        assert!(token.len() >= 16);
        let request = |path: &str| {
            let mut stream = std::net::TcpStream::connect(authority).unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nhost: {authority}\r\nauthorization: Bearer {token}\r\nconnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200"), "{path}");
            assert!(!response.contains(token), "{path}");
        };
        request("/api/runtime");
        request("/api/diagnostics");
        let status = Process::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(child.wait().unwrap().success());
        let log = std::fs::read_to_string(root.path().join("logs/rs-termix.log")).unwrap();
        assert!(log.contains(&format!("listening on {authority}")));
        assert!(log.contains("shutdown requested"));
        assert!(!log.contains(token));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn crash_exit_follows_the_runtime_drop_that_stops_children() {
        use std::process::{Command as Process, Stdio};
        const CHILD: &str = "RS_TERMIX_TEST_CRASH_DIR";
        if let Some(dir) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            diagnostics::init(&dir.join("hosts.sqlite3"), false);
            let _ = finish(|| {
                let runtime = tokio::runtime::Runtime::new()?;
                runtime.block_on(async {
                    let mut sleeper = tokio::process::Command::new("sleep")
                        .arg("60")
                        .kill_on_drop(true)
                        .spawn()
                        .unwrap();
                    std::fs::write(dir.join("pid"), sleeper.id().unwrap().to_string()).unwrap();
                    tokio::spawn(async move { sleeper.wait().await });
                    assert!(std::panic::catch_unwind(|| panic!("window failed")).is_err());
                });
                Ok(())
            });
            unreachable!("a crashed process exits");
        }
        let root = tempfile::tempdir().unwrap();
        let status = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::crash_exit_follows_the_runtime_drop_that_stops_children",
            ])
            .env(CHILD, root.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(101));
        let pid = std::fs::read_to_string(root.path().join("pid")).unwrap();
        // Nothing may reap an orphan in a container, so a zombie counts as dead.
        let alive = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, state)| !state.starts_with(['Z', 'X']))
            })
        };
        for _ in 0..200 {
            if !alive() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = Process::new("kill").arg(&pid).status();
        panic!("the child outlived the crashed process");
    }
    #[tokio::test]
    async fn quick_connect_is_ephemeral_validated_and_authorized() {
        let (app, token, path) = app_enabled(true).await;
        let quick = json!({"quick":{"address":"example.test","port":22,"username":"user"}});
        assert_eq!(
            call(&app, "wrong", "POST", "/api/terminal-ticket", quick.clone())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, first) =
            call(&app, &token, "POST", "/api/terminal-ticket", quick.clone()).await;
        assert_eq!(status, StatusCode::OK);
        let (_, second) = call(&app, &token, "POST", "/api/terminal-ticket", quick).await;
        assert!(first["hostId"].as_str().unwrap().starts_with("quick-"));
        assert_ne!(first["hostId"], second["hostId"]);
        assert_ne!(first["ticket"], second["ticket"]);
        assert_eq!(
            call(&app, &token, "GET", "/api/hosts", Value::Null).await.1,
            json!([])
        );
        for invalid in [
            json!({"quick":{"address":"-oProxyCommand=bad","port":22,"username":"user"}}),
            json!({"quick":{"address":"example.test","port":0,"username":"user"}}),
            json!({"quick":{"address":"example.test","port":22,"username":"user@other"}}),
            json!({"hostId":"x","quick":{"address":"example.test","port":22,"username":"user"}}),
        ] {
            assert_eq!(
                call(&app, &token, "POST", "/api/terminal-ticket", invalid)
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        let host = json!({"name":"Saved","address":"saved.test","port":22,"username":"user","folder":"","tags":[],"pinned":false});
        let (_, saved) = call(&app, &token, "POST", "/api/hosts", host).await;
        let (status, ticket) = call(
            &app,
            &token,
            "POST",
            "/api/terminal-ticket",
            json!({"hostId":saved["id"]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ticket["hostId"], saved["id"]);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn scripts_require_authenticated_saved_host_and_current_review() {
        let (app, token, path) = app_enabled(true).await;
        let expected = json!({"username":"user","address":"fixture.test","port":22});
        let mut target = expected.clone();
        target["name"] = json!("Demo");
        let (status, host) = call(&app, &token, "POST", "/api/hosts", target).await;
        assert_eq!(status, StatusCode::CREATED);
        let url = "/api/scripts";
        let mut save = json!({"action":"save","hostId":host["id"],"expected":expected,
            "name":"Info","command":"printf '%s' \"$RS_name\"","directory":"./work"});
        assert_eq!(
            call(&app, "wrong", "POST", url, save.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        let mut invalid = save.clone();
        invalid["action"] = json!("run");
        assert_eq!(
            call(&app, &token, "POST", url, invalid).await.0,
            StatusCode::BAD_REQUEST
        );
        save["expected"]["port"] = json!(1234);
        assert_eq!(
            call(&app, &token, "POST", url, save.clone()).await.0,
            StatusCode::CONFLICT
        );
        save["expected"] = expected.clone();
        let (status, reply) = call(&app, &token, "POST", url, save.clone()).await;
        assert_eq!(status, StatusCode::OK);
        let saved = &reply["scripts"][0];
        assert_eq!(saved["parameters"], json!(["name"]));
        let mut review = json!({"action":"preview","hostId":host["id"],"expected":expected,
            "id":saved["id"],"revision":saved["revision"],"values":[]});
        assert_eq!(
            call(&app, &token, "POST", url, review.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        review["values"] = json!(["a'b"]);
        let (status, reply) = call(&app, &token, "POST", url, review.clone()).await;
        assert_eq!(status, StatusCode::OK);
        let run = json!({"id":saved["id"],"revision":saved["revision"],"values":["a'b"],"preview":reply["preview"]});
        let valid = json!({"hostId":host["id"],"expected":expected,"script":run});
        let ticket = "/api/terminal-ticket";
        for invalid in [
            json!({"quick":expected,"script":run}),
            json!({"hostId":host["id"],"script":run}),
            json!({"hostId":host["id"],"expected":expected,"script":run,"directory":"elsewhere"}),
            json!({"hostId":host["id"],"expected":expected,"script":{"command":"pwd"}}),
        ] {
            assert_eq!(
                call(&app, &token, "POST", ticket, invalid).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let mut altered = valid.clone();
        altered["script"]["values"] = json!(["other"]);
        assert_eq!(
            call(&app, &token, "POST", ticket, altered).await.0,
            StatusCode::CONFLICT
        );
        let (status, reply) = call(&app, &token, "POST", ticket, valid.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(reply["ticket"].is_string());
        assert!(!reply.to_string().contains("printf"));
        let remove = json!({"hostId":host["id"],"action":"remove","expected":expected,"id":saved["id"],"revision":saved["revision"]});
        let reply = call(&app, &token, "POST", url, remove).await.1;
        assert_eq!(reply, json!({"scripts":[]}));
        assert_eq!(
            call(&app, &token, "POST", ticket, valid).await.0,
            StatusCode::CONFLICT
        );
        let _ = tokio::fs::remove_file(path).await;
    }

    #[tokio::test]
    async fn directory_tickets_require_a_reviewed_saved_destination_and_literal_path() {
        let (app, token, path) = app_enabled(true).await;
        let (_, host) = call(
            &app,
            &token,
            "POST",
            "/api/hosts",
            json!({"name":"Demo","address":"demo.test","username":"user"}),
        )
        .await;
        let expected = json!({"address":"demo.test","port":22,"username":"user"});
        let route = "/api/terminal-ticket";
        for invalid in [
            json!({"hostId":host["id"],"directory":"/tmp"}),
            json!({"quick":expected,"directory":"."}),
            json!({"hostId":host["id"],"expected":expected,"directory":"bad\npath"}),
            json!({"hostId":host["id"],"expected":expected,"directory":"a".repeat(4097)}),
            json!({"hostId":host["id"],"expected":expected,"directory":""}),
            json!({"hostId":host["id"],"expected":expected,"directory":".","command":"pwd"}),
        ] {
            let (status, response) = call(&app, &token, "POST", route, invalid).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(response.get("ticket").is_none());
        }
        let (status, result) = call(
            &app,
            &token,
            "POST",
            route,
            json!({
                "hostId":host["id"],"expected":expected,"directory":"./a'b 雪",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(result["ticket"].is_string());
        assert!(result.get("directory").is_none());
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn saved_ticket_refuses_changed_destination_without_allocating() {
        let (app, token, path) = app_enabled(true).await;
        let host = json!({"name":"Saved","address":"saved.test","port":22,"username":"user","folder":"","tags":[],"pinned":false});
        let (_, saved) = call(&app, &token, "POST", "/api/hosts", host.clone()).await;
        let expected = json!({"address":"saved.test","port":22,"username":"user"});
        let mut changed = host;
        changed["address"] = json!("changed.test");
        assert_eq!(
            call(
                &app,
                &token,
                "PUT",
                &format!("/api/hosts/{}", saved["id"].as_str().unwrap()),
                changed
            )
            .await
            .0,
            StatusCode::OK
        );
        for _ in 0..65 {
            let (status, result) = call(
                &app,
                &token,
                "POST",
                "/api/terminal-ticket",
                json!({"hostId":saved["id"],"expected":expected}),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(
                result["error"],
                "Host changed. Reopen it from Hosts to review the destination."
            );
            assert!(result.get("ticket").is_none());
        }
        let(status,result)=call(&app,&token,"POST","/api/terminal-ticket",json!({"hostId":saved["id"],"expected":{"address":"changed.test","port":22,"username":"user"}})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(result["ticket"].is_string());
        let _ = tokio::fs::remove_file(path).await;
    }
    #[test]
    fn the_restart_command_quotes_every_option_of_the_run() {
        let parsed = |args: &[&str]| {
            Cli::parse_from(std::iter::once("rs-termix").chain(args.iter().copied()))
        };
        let given = parsed(&[
            "--db",
            "/tmp/my data/it's.sqlite",
            "--known-hosts=-hosts",
            "--verbose",
            "serve",
            "--port",
            "0",
            "--enable-docker",
            "--enable-terminal",
        ]);
        let command = restart_command(OsStr::new("/opt/rs termix"), &given, 5005);
        #[cfg(not(windows))]
        assert_eq!(
            command.as_deref(),
            Some(
                "'/opt/rs termix' --db '/tmp/my data/it'\\''s.sqlite' --known-hosts=-hosts \
                 --verbose serve --port 5005 --enable-terminal --enable-docker"
            )
        );
        #[cfg(windows)]
        assert!(command.unwrap().starts_with("& '/opt/rs termix' --db "));
        assert_eq!(quoted("", false), "''");
        assert_eq!(quoted("$(id);*", false), "'$(id);*'");
        // PowerShell, checked on every platform.
        assert_eq!(
            command_line(
                &[r"C:\Program Files\rs-termix\rs-termix.exe", "serve"],
                true
            ),
            r"& 'C:\Program Files\rs-termix\rs-termix.exe' serve"
        );
        assert_eq!(
            command_line(&[r"C:\rs\rs-termix.exe", "--db", r"C:\a,b.sqlite"], true),
            r"C:\rs\rs-termix.exe --db 'C:\a,b.sqlite'"
        );
        assert_eq!(quoted("$env:A `n %B% @c", true), "'$env:A `n %B% @c'");
        assert_eq!(quoted("it's\u{2019}", true), "'it''s\u{2019}\u{2019}'");
        let line = parsed(&["--db", "two\nlines", "serve"]);
        assert_eq!(restart_command(OsStr::new("rs-termix"), &line, 1), None);
        let other = parsed(&["hosts"]);
        assert_eq!(restart_command(OsStr::new("rs-termix"), &other, 1), None);
    }
    #[tokio::test]
    async fn every_api_route_but_the_ticket_routes_needs_the_token() {
        let (app, token, path) = app_enabled(true).await;
        for (method, routes) in [
            (
                "GET",
                &[
                    "/api/runtime",
                    "/api/status",
                    "/api/diagnostics",
                    "/api/hosts",
                    "/api/layouts",
                    "/api/ai/context",
                    "/api/ai/mcp",
                    "/api/unknown",
                ][..],
            ),
            (
                "POST",
                &[
                    "/api/hosts",
                    "/api/terminal-ticket",
                    "/api/scripts",
                    "/api/network",
                    "/api/import/termix",
                    "/api/layouts",
                    "/api/ai",
                    "/api/sync",
                    "/api/ssh",
                    "/api/files",
                    "/api/bookmarks",
                    "/api/docker",
                    "/api/docker/download",
                    "/api/docker/streams",
                    "/api/docker/exec",
                    "/api/projects",
                ][..],
            ),
            ("PUT", &["/api/hosts/x"][..]),
            ("DELETE", &["/api/hosts/x"][..]),
        ] {
            for route in routes {
                let (status, _) = call(&app, "wrong", method, route, json!({})).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {route}");
            }
        }
        // These take a ticket instead.
        for route in ["/api/terminal/x", "/api/stream/x", "/api/files/download/x"] {
            let (status, _) = call(&app, "wrong", "GET", route, Value::Null).await;
            assert_ne!(status, StatusCode::UNAUTHORIZED, "{route}");
        }
        // A file as a raw body, as an upload sends it.
        let put = async |authorization: Option<String>, marked: bool| {
            let mut request = axum::http::Request::builder()
                .method("PUT")
                .uri("/api/files/transfers/x/0")
                .header("host", "127.0.0.1:4317")
                .header("content-type", "application/octet-stream");
            if let Some(authorization) = authorization {
                request = request.header("authorization", authorization);
            }
            if marked {
                request = request.header("x-rs-termix-request", "1");
            }
            let request = request.body(axum::body::Body::from("data")).unwrap();
            app.clone().oneshot(request).await.unwrap().status()
        };
        let bearer = Some(format!("Bearer {token}"));
        let status = put(bearer.clone(), false).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(put(None, true).await, StatusCode::UNAUTHORIZED);
        // With both it passes the guard, and the upload route knows no such transfer.
        assert_eq!(put(bearer, true).await, StatusCode::NOT_FOUND);
        cleanup(app, path);
    }
    #[tokio::test]
    async fn rest_lifecycle_and_authentication() {
        let (app, token, path) = app().await;
        assert_eq!(
            call(&app, "wrong", "GET", "/api/hosts", Value::Null)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let host = json!({"name":"Example","address":"example.test","port":22,"username":"user","folder":"","tags":[],"pinned":false});
        let (status, created) = call(&app, &token, "POST", "/api/hosts", host.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = created["id"].as_str().unwrap();
        let route = format!("/api/hosts/{id}");
        let mut updated = host;
        updated["name"] = json!("Renamed");
        assert_eq!(
            call(&app, &token, "PUT", &route, updated).await.1["name"],
            "Renamed"
        );
        assert_eq!(
            call(&app, &token, "GET", "/api/hosts", Value::Null)
                .await
                .1
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            call(&app, &token, "DELETE", &route, Value::Null).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(&app, &token, "GET", "/api/hosts", Value::Null).await.1,
            json!([])
        );
        assert_eq!(
            call(&app, &token, "POST", "/api/ai", json!({"message":"hello"}))
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            call(
                &app,
                &token,
                "POST",
                "/api/terminal-ticket",
                json!({"hostId":"x"})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn import_previews_before_apply() {
        let (app, token, path) = app().await;
        let data =
            json!({"hosts":[{"name":"Imported","ip":"example.test","port":22,"username":"user"}]});
        let (status, report) = call(&app, &token, "POST", "/api/import/termix", data.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["applied"], false);
        assert_eq!(
            call(&app, &token, "GET", "/api/hosts", Value::Null).await.1,
            json!([])
        );
        let (status, report) =
            call(&app, &token, "POST", "/api/import/termix?apply=true", data).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["applied"], true);
        assert_eq!(
            call(&app, &token, "GET", "/api/hosts", Value::Null)
                .await
                .1
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn rejects_cross_origin_rebinding_and_forms() {
        let (app, token, path) = app().await;
        for (host, origin) in [
            ("attacker.test:4317", "http://127.0.0.1:4317"),
            ("127.0.0.1:4317", "https://evil.test"),
        ] {
            let req = axum::http::Request::builder()
                .uri("/api/hosts")
                .header("host", host)
                .header("origin", origin)
                .header("authorization", format!("Bearer {token}"))
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(
                app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/api/hosts")
            .header("host", "127.0.0.1:4317")
            .header("content-type", "text/plain")
            .body(axum::body::Body::from("{}"))
            .unwrap();
        assert_eq!(
            app.oneshot(req).await.unwrap().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        let _ = tokio::fs::remove_file(path).await;
    }

    pub(crate) fn cleanup(app: Router, path: PathBuf) {
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn ssh_route_is_guarded_bounded_and_needs_an_ssh_tool() {
        let (app, token, path) = app().await;
        let list = json!({"action":"prompts"});
        assert_eq!(
            call(&app, "wrong", "POST", "/api/ssh", list.clone())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, reply) = call(&app, &token, "POST", "/api/ssh", list.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("--enable-terminal")
        );
        cleanup(app, path);

        let (app, token, path) = app_enabled(true).await;
        let (status, reply) = call(&app, &token, "POST", "/api/ssh", list).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reply["prompts"], json!([]));
        assert!(reply["generation"].is_u64());
        let gone = json!({"action":"answer","id":"gone","answer":{"type":"secret","value":"private-fixture"}});
        let (status, reply) = call(&app, &token, "POST", "/api/ssh", gone).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!reply.to_string().contains("private-fixture"));
        for bad in [
            json!({"action":"answer","id":"x","answer":{"type":"secret","value":"private-fixture","extra":1}}),
            json!({"action":"forgetSecret","hostId":"h","kind":"private-fixture"}),
            json!({"action":"exec","command":"private-fixture"}),
        ] {
            let (status, reply) = call(&app, &token, "POST", "/api/ssh", bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!reply.to_string().contains("private-fixture"));
        }
        let large = json!({"action":"rememberPassword","hostId":"h","password":"x".repeat(20_000)});
        assert_eq!(
            call(&app, &token, "POST", "/api/ssh", large).await.0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        cleanup(app, path);
    }

    #[tokio::test]
    async fn each_flag_opens_its_part_of_the_ssh_route() {
        for flags in 0..8 {
            let [terminals, docker, vpn] = [1, 2, 4].map(|bit| flags & bit != 0);
            let case = format!("terminals {terminals}, docker {docker}, vpn {vpn}");
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("test.sqlite");
            let (mut state, token) = state_at(&path, terminals).await;
            state.docker = docker::Manager::new(&path, docker).with_engine(state.ssh.clone());
            state.network =
                network::Manager::new(&path, terminals, vpn).with_engine(state.ssh.clone());
            let ssh = state.ssh.clone();
            let app = router(state);
            let send = async |body: Value| call(&app, &token, "POST", "/api/ssh", body).await;
            let open = |allowed, status| {
                if allowed {
                    status
                } else {
                    StatusCode::FORBIDDEN
                }
            };

            let any = open(terminals || docker || vpn, StatusCode::OK);
            assert_eq!(send(json!({"action": "prompts"})).await.0, any, "{case}");
            let subject = ssh::Subject {
                host_id: None,
                profile_id: Some("office".into()),
                target: "Office".into(),
            };
            let kind = ssh::PromptKind::Password {
                retry: false,
                can_remember: false,
            };
            let question = ssh
                .prompts()
                .ask_about(subject, ssh::Purpose::Vpn, kind, None);
            let page = async {
                let id = ssh.prompts().list()[0].id.clone();
                let answer = json!({"action": "answer", "id": id,
                    "answer": {"type": "secret", "value": "do-not-reflect"}});
                let (status, reply) = send(answer).await;
                assert_eq!(status, any, "{case}");
                assert!(!reply.to_string().contains("do-not-reflect"));
                let answered = ssh.prompts().list().is_empty();
                assert_eq!(answered, status == StatusCode::OK, "{case}");
                // So that the question ends in any case.
                let cancel = serde_json::from_value(json!({"type": "cancel"}));
                let _ = ssh.prompts().answer(&id, cancel.unwrap());
            };
            // The question is asked first: join polls in this order.
            let (_, ()) = tokio::join!(question, page);

            // VPN alone opens nothing else. The host does not exist, and a test needs terminals.
            let tools = terminals || docker;
            let expected = json!({"address": "ssh.invalid", "port": 22, "username": "demo"});
            for (body, status) in [
                (
                    json!({"action": "status", "hostId": "gone"}),
                    open(tools, StatusCode::NOT_FOUND),
                ),
                (
                    json!({"action": "preferences", "hostId": "gone", "auth": "auto",
                        "sshEngine": "builtin"}),
                    open(tools, StatusCode::NOT_FOUND),
                ),
                (
                    json!({"action": "rememberPassword", "hostId": "gone",
                        "password": "do-not-reflect"}),
                    open(tools, StatusCode::NOT_FOUND),
                ),
                (
                    json!({"action": "forgetSecret", "hostId": "gone", "kind": "password"}),
                    open(tools, StatusCode::NOT_FOUND),
                ),
                (
                    json!({"action": "forgetHostKey", "address": "ssh.invalid", "port": 22,
                        "fingerprint": "SHA256:synthetic"}),
                    open(tools, StatusCode::CONFLICT),
                ),
            ] {
                let (got, reply) = send(body.clone()).await;
                assert_eq!(got, status, "{case}: {body}");
                assert!(!reply.to_string().contains("do-not-reflect"));
            }
            let test = json!({"action": "test", "hostId": "gone", "expected": expected});
            let got = send(test).await.0;
            assert_eq!(got == StatusCode::FORBIDDEN, !terminals, "{case}: {got}");
        }
    }

    #[tokio::test]
    async fn hosts_keep_credentials_write_only_and_report_their_ssh_settings() {
        let (app, token, path) = app_enabled(true).await;
        let runtime = call(&app, &token, "GET", "/api/runtime", Value::Null)
            .await
            .1;
        assert!(runtime["keyringAvailable"].is_boolean());
        let profile = json!({"name":"Box","address":"box.invalid","port":22,"username":"demo"});
        let mut add = profile.clone();
        add["password"] = json!("private-fixture");
        add["remember"] = json!(false);
        add["auth"] = json!("password");
        let (status, host) = call(&app, &token, "POST", "/api/hosts", add).await;
        assert_eq!(status, StatusCode::CREATED, "{host}");
        assert_eq!(host["auth"], "password");
        assert_eq!(host["sshEngine"], "builtin");
        assert_eq!(host["savedPassword"], false);
        assert!(!host.to_string().contains("private-fixture"));
        let url = format!("/api/hosts/{}", host["id"].as_str().unwrap());

        // One setting alone keeps the other.
        let mut change = profile.clone();
        change["sshEngine"] = json!("system");
        let (status, saved) = call(&app, &token, "PUT", &url, change).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["auth"], "password");
        assert_eq!(saved["sshEngine"], "system");
        let (status, saved) = call(&app, &token, "PUT", &url, profile.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["sshEngine"], "system");

        // Remembered in the test keyring, then forgotten.
        let mut remember = profile.clone();
        remember["password"] = json!("private-fixture");
        remember["remember"] = json!(true);
        let (status, saved) = call(&app, &token, "PUT", &url, remember).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["savedPassword"], true);
        let listed = call(&app, &token, "GET", "/api/hosts", Value::Null).await.1;
        assert_eq!(listed[0]["savedPassword"], true);
        assert_eq!(listed[0]["auth"], "password");
        assert!(!listed.to_string().contains("private-fixture"));
        let forget = json!({"action":"forgetSecret","hostId":host["id"],"kind":"password"});
        let (status, state) = call(&app, &token, "POST", "/api/ssh", forget).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state["savedPassword"], false);

        for (field, value) in [("auth", "private-fixture"), ("sshEngine", "other")] {
            let mut bad = profile.clone();
            bad[field] = json!(value);
            let (status, reply) = call(&app, &token, "PUT", &url, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(reply["error"], "Invalid host JSON");
        }
        assert_eq!(
            call(&app, &token, "DELETE", &url, Value::Null).await.0,
            StatusCode::NO_CONTENT
        );
        let status = json!({"action":"status","hostId":host["id"]});
        assert_eq!(
            call(&app, &token, "POST", "/api/ssh", status).await.0,
            StatusCode::NOT_FOUND
        );
        cleanup(app, path);
    }

    /// The routes a page uses, against a server inside this process: save,
    /// test, trust the key, then refuse a changed one until it is forgotten.
    #[tokio::test]
    async fn saved_host_is_tested_trusted_and_protected_against_a_changed_key() {
        use ssh::testing::{Account, Server, USER};
        let server = Server::start(Account::password("right")).await;
        let (app, token, path) = app_enabled(true).await;
        let profile =
            json!({"name":"Lab","address":"127.0.0.1","port":server.port(),"username":USER});
        let mut add = profile;
        add["password"] = json!("right");
        add["auth"] = json!("password");
        let (status, host) = call(&app, &token, "POST", "/api/hosts", add).await;
        assert_eq!(status, StatusCode::CREATED, "{host}");
        let test = json!({"action":"test","hostId":host["id"],
            "expected":{"address":"127.0.0.1","port":server.port(),"username":USER}});

        let running = {
            let (app, token, test) = (app.clone(), token.clone(), test.clone());
            tokio::spawn(async move { call(&app, &token, "POST", "/api/ssh", test).await })
        };
        let prompt = loop {
            let reply = call(
                &app,
                &token,
                "POST",
                "/api/ssh",
                json!({"action":"prompts"}),
            )
            .await
            .1;
            if let Some(prompt) = reply["prompts"].get(0) {
                break prompt.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(prompt["kind"], "host-key");
        assert_eq!(prompt["purpose"], "test");
        assert_eq!(prompt["fingerprint"], server.fingerprint());
        let trust = json!({"action":"answer","id":prompt["id"],"answer":{"type":"trust"}});
        assert_eq!(
            call(&app, &token, "POST", "/api/ssh", trust.clone())
                .await
                .0,
            StatusCode::OK
        );
        let (status, report) = running.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{report}");
        assert_eq!(report["method"], "password");
        assert_eq!(
            call(&app, &token, "POST", "/api/ssh", trust).await.0,
            StatusCode::CONFLICT,
            "a question is answered once"
        );

        server.rotate_host_key();
        server.drop_connections();
        let (status, reply) = call(&app, &token, "POST", "/api/ssh", test.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["code"], "host-key-changed");
        assert_eq!(
            reply["hostKey"]["offered"]["fingerprint"],
            server.fingerprint()
        );
        let old = reply["hostKey"]["stored"][0]["fingerprint"].clone();
        let forget = |fingerprint: &Value| {
            json!({"action":"forgetHostKey","address":"127.0.0.1","port":server.port(),
                "fingerprint":fingerprint})
        };
        let offered = reply["hostKey"]["offered"]["fingerprint"].clone();
        assert_eq!(
            call(&app, &token, "POST", "/api/ssh", forget(&offered))
                .await
                .0,
            StatusCode::CONFLICT,
            "only a key that was shown as stored can be forgotten"
        );
        let (status, removed) = call(&app, &token, "POST", "/api/ssh", forget(&old)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(removed["removed"], 1);
        cleanup(app, path);
    }

    /// A key, then a one-time code: the web form leaves such a host on `auto`.
    #[tokio::test]
    async fn an_attached_key_can_be_followed_by_the_servers_question() {
        use ssh::testing::{Account, Server, USER, ed25519};
        let key = ed25519();
        let server = Server::start(Account {
            keys: vec![key.public_key().clone()],
            question: Some(("Code:".into(), "123456".into())),
            both: true,
            ..Account::default()
        })
        .await;
        let (app, token, path) = app_enabled(true).await;
        let mut add =
            json!({"name":"Lab","address":"127.0.0.1","port":server.port(),"username":USER});
        add["privateKey"] = json!(&*key.to_openssh(Default::default()).unwrap());
        let (status, host) = call(&app, &token, "POST", "/api/hosts", add).await;
        assert_eq!(status, StatusCode::CREATED, "{host}");
        assert_eq!(host["auth"], "auto");
        let test = json!({"action":"test","hostId":host["id"],
            "expected":{"address":"127.0.0.1","port":server.port(),"username":USER}});
        let running = {
            let (app, token) = (app.clone(), token.clone());
            tokio::spawn(async move { call(&app, &token, "POST", "/api/ssh", test).await })
        };
        while !running.is_finished() {
            let request = json!({"action":"prompts"});
            let reply = call(&app, &token, "POST", "/api/ssh", request).await.1;
            if let Some(prompt) = reply["prompts"].get(0) {
                let answer = match prompt["kind"].as_str().unwrap() {
                    "host-key" => json!({"type":"trust"}),
                    "interactive" => json!({"type":"fields","values":["123456"]}),
                    other => panic!("unexpected question: {other}"),
                };
                let answer = json!({"action":"answer","id":prompt["id"],"answer":answer});
                call(&app, &token, "POST", "/api/ssh", answer).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let (status, report) = running.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{report}");
        cleanup(app, path);
    }

    #[tokio::test]
    async fn saving_can_drop_the_passwords_held_for_a_host() {
        let (app, token, path) = app().await;
        let profile = json!({"name":"Box","address":"box.invalid","port":22,"username":"demo"});
        let mut add = profile.clone();
        add["password"] = json!("private-fixture");
        add["remember"] = json!(true);
        let (status, host) = call(&app, &token, "POST", "/api/hosts", add).await;
        assert_eq!(status, StatusCode::CREATED, "{host}");
        assert_eq!(host["savedPassword"], true);
        let url = format!("/api/hosts/{}", host["id"].as_str().unwrap());
        let mut ask = profile;
        ask["auth"] = json!("auto");
        ask["forgetSaved"] = json!(true);
        let (status, saved) = call(&app, &token, "PUT", &url, ask).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["savedPassword"], false);
        let listed = call(&app, &token, "GET", "/api/hosts", Value::Null).await.1;
        assert_eq!(listed[0]["savedPassword"], false);
        cleanup(app, path);
    }

    /// The production key store itself. Without a key it never touches the
    /// device key of the person running the tests.
    #[tokio::test]
    async fn key_store_saves_a_host_and_refuses_to_replace_and_remove_at_once() {
        let (app, _, path) = app().await;
        let store = Store::open(&path).await.unwrap();
        let draft: NewHost = serde_json::from_value(
            json!({"name":"Box","address":"box.invalid","port":22,"username":"demo"}),
        )
        .unwrap();
        let both = Some(zeroize::Zeroizing::new("synthetic".into()));
        assert!(
            identity::save(&store, "", draft.clone(), both, true)
                .await
                .is_err()
        );
        let host = identity::save(&store, "", draft.clone(), None, false)
            .await
            .unwrap();
        identity::save(&store, &host.id, draft, None, true)
            .await
            .unwrap();
        assert!(store.private_key_hosts().await.unwrap().is_empty());
        cleanup(app, path);
    }
}
