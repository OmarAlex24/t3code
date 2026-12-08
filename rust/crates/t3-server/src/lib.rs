//! The `t3-server` binary's library: startup, bootstrap, HTTP routes and live RPC handlers.

pub mod auth;
pub mod bootstrap;
pub mod fs_ops;
pub mod handlers;
pub mod handlers_attachments;
pub mod handlers_checkpoints;
pub mod handlers_device;
pub mod handlers_guest;
pub mod handlers_http_extra;
pub mod handlers_issues;
pub mod handlers_launch;
pub mod handlers_lifecycle;
pub mod handlers_mcp_config;
pub mod handlers_orch_queries;
pub mod handlers_peer_links;
pub mod handlers_preview;
pub mod handlers_projects_extra;
pub mod handlers_projects_fs;
pub mod handlers_providers_acp;
pub mod handlers_pull_requests;
pub mod handlers_scheduled_tasks;
pub mod handlers_server_diag;
pub mod handlers_settings;
pub mod handlers_source_control;
pub mod handlers_subscriptions;
pub mod handlers_terminal;
pub mod handlers_thread_stream;
pub mod handlers_vcs;
pub mod handlers_workflows;
pub mod handlers_workspace_review;
pub mod http;
pub mod http_pairing;
pub mod keybindings;
pub mod provider_runtime;
pub mod runtime_state;
pub mod shell_bus;
pub mod static_web;
#[cfg(test)]
pub(crate) mod test_support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use t3_contracts::desktop_bootstrap::DesktopBackendBootstrapMode;
use t3_rpc::auth::AuthConfig;
use t3_rpc::auth::BrowserPolicy;
use t3_rpc::ws::RpcState;
use t3_sqlite::error::SqliteError;
use t3_sqlite::pool::SqlitePool;

use crate::bootstrap::BootstrapError;
use crate::handlers::{ConfigInputs, ServerContext, build_server_config, rpc_router};

/// The `serverVersion` the TS server reports (`apps/server/package.json`).
pub const SERVER_VERSION: &str = env!("T3_SERVER_VERSION");

/// How long upgraded WebSockets may keep the server from stopping after a signal.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Everything `serve` needs after the bootstrap envelope was read: the parsed CLI and the
/// envelope, if one arrived.
pub struct Prepared {
    cli: bootstrap::Cli,
    envelope: Option<t3_contracts::desktop_bootstrap::DesktopBackendBootstrap>,
}

/// Reports a startup failure on stderr, printing the usage for a usage error, and returns the
/// exit code the failure asks for.
#[must_use]
pub fn report_startup_error(error: &BootstrapError) -> i32 {
    eprintln!("{error}");
    if matches!(error, BootstrapError::Usage(_)) {
        eprintln!("{}", bootstrap::usage());
    }
    error.exit_code()
}

/// Parses the command line, claims the bootstrap descriptor and reads the envelope. This runs
/// before any tokio runtime exists: a runtime's own epoll and eventfd descriptors reuse the
/// descriptor number the desktop app hands us.
///
/// # Errors
/// Any [`BootstrapError`] the command line or the bootstrap envelope raised.
pub fn prepare(args: impl Iterator<Item = String>) -> Result<Prepared, BootstrapError> {
    let cli = bootstrap::parse_args(args)?;
    let envelope = bootstrap::read_bootstrap_envelope(cli.delivery)?;
    Ok(Prepared { cli, envelope })
}

/// Serves requests until a signal, and returns the process exit code.
///
/// # Errors
/// Never: a startup failure exits the process from inside instead.
pub async fn serve(prepared: Prepared) -> i32 {
    match start(prepared).await {
        Ok(code) => code,
        Err(error) => report_startup_error(&error),
    }
}

/// [`serve`], answering a startup failure instead of reporting it, so an in-process caller can
/// tell another server owning the state directory from a real failure.
///
/// # Errors
/// The [`BootstrapError`] that stopped the server from starting.
pub async fn try_serve(prepared: Prepared) -> Result<i32, BootstrapError> {
    start(prepared).await
}

/// Prepares and serves in one call, for in-process callers.
pub async fn run(args: impl Iterator<Item = String>) -> i32 {
    match prepare(args) {
        Ok(prepared) => serve(prepared).await,
        Err(error) => report_startup_error(&error),
    }
}

async fn start(prepared: Prepared) -> Result<i32, BootstrapError> {
    let Prepared { cli, envelope } = prepared;
    let (host, port) = match &envelope {
        Some(envelope) => (envelope.host.clone(), envelope.port.get()),
        None => (cli.host.clone(), cli.port),
    };
    let t3_home =
        bootstrap::resolve_t3_home(&cli, envelope.as_ref()).ok_or(BootstrapError::MissingT3Home)?;
    let paths = bootstrap::derive_server_paths(&t3_home);

    // The lock connection must outlive the served requests: SQLite releases it on process exit.
    let ownership_lock = bootstrap::acquire_ownership_lock(&paths)?;
    let pool = Arc::new(
        SqlitePool::open(paths.db_path.clone(), 2)
            .map_err(|cause| startup("open the state database", cause))?,
    );
    pool.write(t3_sqlite::migrations::run_all)
        .await
        .map_err(|cause| startup("run the state database migrations", cause))?;
    let database_migration = pool
        .read(|conn| t3_sqlite::migrator::recorded_migrations(conn))
        .await
        .map_err(|cause| startup("read the migration ledger", cause))?
        .into_iter()
        .map(|migration| migration.id)
        .max();
    let environment_id = bootstrap::read_or_create_environment_id(&paths.environment_id_path)?;

    let cwd = std::env::current_dir()
        .map_err(|cause| startup("read the working directory", cause))?
        .display()
        .to_string();
    let desktop = envelope
        .as_ref()
        .is_some_and(|envelope| envelope.mode == DesktopBackendBootstrapMode::Desktop);
    let browser_policy = browser_policy(desktop, port, &host, &paths, environment_id.as_ref());
    let mut config = build_server_config(&ConfigInputs {
        environment_id,
        host: host.clone(),
        desktop,
        cwd,
        keybindings_config_path: paths.keybindings_config_path.clone(),
        logs_dir: paths.logs_dir.clone(),
        database_migration,
    })
    .map_err(|cause| startup("build the server config", cause))?;
    config.auth.session_cookie_name = browser_policy
        .cookie_name
        .parse()
        .map_err(|cause| startup("name the session cookie", cause))?;

    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|cause| startup("bind the listening socket", cause))?;
    let bound_port = listener.local_addr().map_or(port, |address| address.port());
    tracing::info!("t3-server listening on http://{host}:{bound_port}");

    let runtime_state_path = record_runtime_state(&paths, host.as_str(), bound_port);

    let ctx = Arc::new(ServerContext {
        pool: Arc::clone(&pool),
        config,
        paths,
        desktop_readiness_secret: envelope
            .as_ref()
            .and_then(|envelope| envelope.desktop_readiness_secret.clone()),
        shell_bus: Arc::new(shell_bus::ShellBus::new()),
        terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
        effects_available: Arc::new(tokio::sync::Notify::new()),
        asset_signing_key: Arc::new(std::sync::OnceLock::new()),
        preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
        device_state: Arc::new(crate::handlers_device::DeviceState::default()),
        guest_signing_key: Arc::new(std::sync::OnceLock::new()),
        peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
        web_dist: cli.web_dist.clone(),
    });
    let rpc = RpcState {
        auth: Arc::new(open_auth_store(
            &ctx.paths,
            envelope.as_ref(),
            &browser_policy,
        )?),
        router: Arc::new(rpc_router(&ctx)),
    };

    let effect_workers = provider_runtime::start(&ctx);

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, http::app(Arc::clone(&ctx), rpc))
        .with_graceful_shutdown(async move {
            let _ = stop_rx.await;
        })
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        _ = &mut server => {}
        () = shutdown_signal() => {
            let _ = stop_tx.send(());
            // Upgraded WebSockets can keep the graceful stop waiting; the process exits anyway.
            let _ = tokio::time::timeout(SHUTDOWN_GRACE, &mut server).await;
        }
    }
    // Every effect loop stops before the database lock is released: no task outlives the server.
    effect_workers.shutdown(SHUTDOWN_GRACE).await;
    // A stopped server's record would send a pairing token to a port another process may own.
    runtime_state::clear_runtime_state(&runtime_state_path);
    drop(ownership_lock);
    Ok(bootstrap::EXIT_OK)
}

/// Writes the record `t3 pair` discovers this server through, warning when it cannot: losing the
/// record costs pairing discovery, never serving.
fn record_runtime_state(paths: &bootstrap::ServerPaths, host: &str, port: u16) -> PathBuf {
    let state_path = runtime_state::runtime_state_path(&paths.state_dir);
    let running = runtime_state::build_runtime_state(Some(host), port);
    if let Err(cause) = runtime_state::write_runtime_state(&state_path, &running) {
        tracing::warn!("failed to record the server runtime state: {cause}");
    }
    state_path
}

/// The auth store this server serves with, opened under the desktop bootstrap credentials the
/// envelope carries.
fn open_auth_store(
    paths: &bootstrap::ServerPaths,
    envelope: Option<&t3_contracts::desktop_bootstrap::DesktopBackendBootstrap>,
    browser_policy: &BrowserPolicy,
) -> Result<t3_rpc::auth::AuthStore, BootstrapError> {
    let config = AuthConfig {
        desktop_bootstrap_token: envelope.map(|envelope| envelope.desktop_bootstrap_token.clone()),
        desktop_bootstrap_secret: envelope
            .and_then(|envelope| envelope.desktop_bootstrap_secret.clone()),
    };
    let store = auth::open_auth_store(paths, config)
        .map_err(|cause| startup("open the auth store", cause))?;
    Ok(store.with_browser_policy(browser_policy.clone()))
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(termination), Ok(interruption)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        // Without signal support there is nothing to wait for; the grace timeout stops the server.
        std::future::pending::<()>().await;
        return;
    };
    let mut termination = termination;
    let mut interruption = interruption;
    tokio::select! {
        _ = termination.recv() => {}
        _ = interruption.recv() => {}
    }
}

/// TS `SessionStore`'s cookie names and `EnvironmentAuth`'s trusted origins for this launch.
fn browser_policy(
    desktop: bool,
    port: u16,
    host: &str,
    paths: &bootstrap::ServerPaths,
    environment_id: &str,
) -> t3_rpc::auth::BrowserPolicy {
    let instance_key = paths.state_dir.display().to_string();
    let input = t3_rpc::auth::CookieNameInput {
        desktop,
        port,
        host: Some(host),
        instance_key: &instance_key,
        environment_id,
        development: false,
    };
    t3_rpc::auth::BrowserPolicy {
        cookie_name: t3_rpc::auth::resolve_session_cookie_name(&input),
        legacy_cookie_name: t3_rpc::auth::resolve_legacy_session_cookie_name(&input),
        ..t3_rpc::auth::BrowserPolicy::default()
    }
}

fn startup(
    message: &str,
    cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> BootstrapError {
    BootstrapError::Startup {
        message: message.to_owned(),
        cause: cause.into(),
    }
}

impl From<SqliteError> for BootstrapError {
    fn from(cause: SqliteError) -> Self {
        BootstrapError::Startup {
            message: "the state database failed".to_owned(),
            cause: Box::new(cause),
        }
    }
}
