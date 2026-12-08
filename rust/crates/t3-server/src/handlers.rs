//! The live RPC handlers of the `t3-server` binary: `server.getConfig`, `server.probe`,
//! `orchestration.getArchivedShellSnapshot` and `orchestration.subscribeShell` (lane F2-01).

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::StreamExt as _;

use serde_json::{Map, Value, json};
use t3_contracts::auth::{
    ServerAuthBootstrapMethod, ServerAuthDescriptor, ServerAuthPolicy, ServerAuthSessionMethod,
};
use t3_contracts::base::{NonNegativeInt, SafeInt, TrimmedNonEmptyString, WireInt, WireString};
use t3_contracts::environment::{
    ExecutionEnvironmentCapabilities, ExecutionEnvironmentDescriptor, ExecutionEnvironmentPlatform,
    ExecutionEnvironmentPlatformArch, ExecutionEnvironmentPlatformOs,
    ORCHESTRATION_PROTOCOL_VERSION,
};
use t3_contracts::forward_compat::{LiteralTrue, optional_key, optional_nullable};
use t3_contracts::js::js_trim;
use t3_contracts::orchestration_v2::commands::OrchestrationV2Command;
use t3_contracts::server::{ServerConfig, ServerObservability, default_server_settings};
use t3_contracts::{CommandId, DateTimeUtc, EnvironmentId, ProjectId, ThreadId};
use t3_orchestrator::event_sink::{CommitCommandInput, EventSinkError, RejectedCommandInput};
use t3_orchestrator::reducer::{
    Decision, OrchestratorError, ProjectCommandError, ReducerContext, ThreadState, decide,
    decide_project,
};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::error::SqliteError;
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::shell::ShellSubscriberOptions;

use crate::bootstrap::{ServerPaths, hostname_label};
use t3_orchestrator::reducer::ProjectState as ReducerProjectState;
use t3_sqlite::queries::projects::ProjectState;

/// What the RPC handlers and the HTTP routes share.
#[derive(Clone)]
pub struct ServerContext {
    /// The state database.
    pub pool: Arc<SqlitePool>,
    /// The `server.getConfig` value, already built.
    pub config: ServerConfig,
    /// The files this server reads and writes.
    pub paths: ServerPaths,
    /// The desktop readiness secret; `None` when the launch carried no desktop bootstrap.
    pub desktop_readiness_secret: Option<String>,
    /// Live shell deltas for open `orchestration.subscribeShell` streams.
    pub shell_bus: Arc<crate::shell_bus::ShellBus>,
    /// Open PTY sessions behind the `terminal.*` RPCs.
    pub terminals: Arc<t3_pty::manager::TerminalManager>,
    /// Wakes the EffectWorker loops when a commit enqueued outbox effects.
    pub effects_available: Arc<tokio::sync::Notify>,
    /// The asset URL signing key, loaded once for this server.
    pub asset_signing_key: Arc<std::sync::OnceLock<[u8; 32]>>,
    /// Preview sessions and browser-profile state behind `preview.*`.
    pub preview_state: Arc<crate::handlers_preview::PreviewState>,
    /// Device host/session state behind `device.*`.
    pub device_state: Arc<crate::handlers_device::DeviceState>,
    /// The guest-share signing key, loaded or created once for this server.
    pub guest_signing_key: Arc<std::sync::OnceLock<[u8; 32]>>,
    /// The one TLS-capable client every peer-link request reuses.
    pub peer_http: Arc<crate::handlers_peer_links::PeerHttp>,
    /// The built web app `--web-dist` names; `None` serves no static files.
    pub web_dist: Option<std::path::PathBuf>,
}

/// The pieces of a [`ServerConfig`] that are not derived from the state database.
pub struct ConfigInputs {
    /// The persisted environment id.
    pub environment_id: EnvironmentId,
    /// The address the server binds to.
    pub host: String,
    /// Whether the launch came from the desktop app.
    pub desktop: bool,
    /// The server's working directory.
    pub cwd: String,
    /// The keybindings config path.
    pub keybindings_config_path: std::path::PathBuf,
    /// The log directory the observability block reports.
    pub logs_dir: std::path::PathBuf,
    /// The highest recorded migration id; `None` when the ledger is empty.
    pub database_migration: Option<i64>,
}

/// Failures of building the server config and answering RPC requests.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// A value the contract requires could not be built.
    #[error("{message}: {cause}")]
    Invalid {
        /// What the server was building.
        message: String,
        /// Why the value is invalid.
        cause: Box<dyn std::error::Error + Send + Sync>,
    },
    /// The state database refused the read.
    #[error(transparent)]
    Sqlite(#[from] t3_sqlite::error::SqliteError),
    /// The RPC value could not be encoded.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl ServerContext {
    /// The environment descriptor `server.getConfig` and `/.well-known/t3/environment` share.
    #[must_use]
    pub fn descriptor(&self) -> &ExecutionEnvironmentDescriptor {
        &self.config.environment
    }
}

/// Builds the `server.getConfig` value: optional capabilities and feature flags stay unadvertised.
pub fn build_server_config(inputs: &ConfigInputs) -> Result<ServerConfig, ServerError> {
    let descriptor = ExecutionEnvironmentDescriptor {
        environment_id: inputs.environment_id.clone(),
        label: trimmed("the environment label", &hostname_label())?,
        platform: ExecutionEnvironmentPlatform {
            os: host_os(),
            arch: host_arch(),
            machine: None,
        },
        server_version: trimmed("the server version", env!("T3_SERVER_VERSION"))?,
        orchestration_protocol_version: Some(safe_int(
            "the orchestration protocol version",
            ORCHESTRATION_PROTOCOL_VERSION,
        )?),
        database_migration: match inputs.database_migration {
            Some(id) => Some(safe_int("the database migration", id)?),
            None => None,
        },
        capabilities: capabilities()?,
    };
    let keybindings_wire = crate::keybindings::state_wire(&crate::keybindings::read_state(
        &inputs.keybindings_config_path,
    ));
    Ok(ServerConfig {
        environment: descriptor,
        auth: auth_descriptor(&inputs.host, inputs.desktop)?,
        cwd: trimmed("the working directory", &inputs.cwd)?,
        hostname: None,
        keybindings_config_path: trimmed(
            "the keybindings config path",
            &inputs.keybindings_config_path.display().to_string(),
        )?,
        keybindings: keybindings_wire.0,
        issues: keybindings_wire.1,
        providers: dev_replay_providers(),
        available_editors: Vec::new(),
        remote_open_targets: None,
        direct_endpoints: None,
        observability: observability(&inputs.logs_dir)?,
        settings: default_settings()?,
        managed_policy: None,
        shell_resume_completion_marker: None,
        shell_thread_families: None,
        thread_link_metadata: None,
        shell_older_settled: None,
        shell_reveal_in_file_manager: None,
        shell_reveal_in_file_manager_kind: None,
        thread_resume_completion_marker: None,
        thread_snapshot_pagination: None,
        thread_find: None,
        thread_find_progressive: None,
        feature_flags: None,
        secret_provider_settings: None,
        secret_references: None,
        secret_request_references: None,
        scratch_workspace_root: None,
        new_projects_root: None,
        last_event_loop_stall: None,
        server_time: None,
        environment_themes: None,
        usage_limit_sources: None,
        host_pressure: None,
    })
}

/// The providers `server.getConfig` advertises: the `Replay (dev)` instance
/// (`ProviderInstanceRegistryHydration.ts`), ready and installed without a live registry.
/// The scenarios `apps/server/scripts/dev-replay-agent.ts` lists as `availableModels`; TS learns
/// them from the agent's `session/new`, this port does not probe it.
const DEV_REPLAY_SCENARIOS: [(&str, &str); 8] = [
    ("showcase", "Showcase"),
    ("todo-list", "Plan and reads"),
    ("approval", "Write approval"),
    ("question", "Question"),
    ("multi-turn", "Multi turn"),
    ("command-output", "Command output"),
    ("bench-heavy", "Heavy turn"),
    ("bench-stream", "Long stream"),
];

fn dev_replay_models() -> Vec<Value> {
    DEV_REPLAY_SCENARIOS
        .iter()
        .enumerate()
        .map(|(index, (slug, name))| {
            let mut model =
                json!({ "slug": slug, "name": name, "isCustom": false, "capabilities": null });
            if index == 0 {
                model["isDefault"] = Value::Bool(true);
            }
            model
        })
        .collect()
}

pub(crate) fn dev_replay_providers() -> Vec<Value> {
    let checked_at = now_iso().unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned());
    vec![json!({
        "instanceId": t3_provider::registry::DEV_REPLAY_INSTANCE_ID,
        "driver": t3_provider::registry::DEV_REPLAY_DRIVER,
        "displayName": "Replay (dev)",
        "enabled": true,
        "installed": true,
        "version": Value::Null,
        "status": "ready",
        "auth": { "status": "unknown" },
        "checkedAt": checked_at,
        "models": dev_replay_models(),
        "slashCommands": [],
        "skills": [],
    })]
}

/// The capabilities this server advertises: only `repositoryIdentity`, which the schema requires.
fn capabilities() -> Result<ExecutionEnvironmentCapabilities, ServerError> {
    serde_json::from_value(json!({ "repositoryIdentity": false })).map_err(|cause| {
        ServerError::Invalid {
            message: "the environment capabilities".to_owned(),
            cause: Box::new(cause),
        }
    })
}

fn default_settings() -> Result<Map<String, Value>, ServerError> {
    let value = default_server_settings().map_err(|cause| ServerError::Invalid {
        message: "the default server settings".to_owned(),
        cause: Box::new(cause),
    })?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| ServerError::Invalid {
            message: "the default server settings".to_owned(),
            cause: Box::new(std::io::Error::other("not a JSON object")),
        })
}

fn safe_int(message: &str, value: i64) -> Result<SafeInt, ServerError> {
    SafeInt::decode_json(&json!(value)).map_err(|cause| ServerError::Invalid {
        message: message.to_owned(),
        cause: Box::new(cause),
    })
}

fn trimmed(message: &str, raw: &str) -> Result<TrimmedNonEmptyString, ServerError> {
    TrimmedNonEmptyString::decode(raw).map_err(|cause| ServerError::Invalid {
        message: message.to_owned(),
        cause: Box::new(cause),
    })
}

fn host_os() -> ExecutionEnvironmentPlatformOs {
    match std::env::consts::OS {
        "macos" => ExecutionEnvironmentPlatformOs::Darwin,
        "linux" => ExecutionEnvironmentPlatformOs::Linux,
        "windows" => ExecutionEnvironmentPlatformOs::Windows,
        _ => ExecutionEnvironmentPlatformOs::Unknown,
    }
}

fn host_arch() -> ExecutionEnvironmentPlatformArch {
    match std::env::consts::ARCH {
        "aarch64" => ExecutionEnvironmentPlatformArch::Arm64,
        "x86_64" => ExecutionEnvironmentPlatformArch::X64,
        _ => ExecutionEnvironmentPlatformArch::Other,
    }
}

fn auth_descriptor(host: &str, desktop: bool) -> Result<ServerAuthDescriptor, ServerError> {
    let policy = if desktop {
        ServerAuthPolicy::DesktopManagedLocal
    } else if is_loopback(host) {
        ServerAuthPolicy::LoopbackBrowser
    } else {
        ServerAuthPolicy::RemoteReachable
    };
    Ok(ServerAuthDescriptor {
        policy,
        bootstrap_methods: vec![ServerAuthBootstrapMethod::DesktopBootstrap],
        session_methods: vec![ServerAuthSessionMethod::BearerAccessToken],
        session_cookie_name: trimmed("the session cookie name", "t3_session")?,
        server_update_scope: None,
    })
}

fn is_loopback(host: &str) -> bool {
    matches!(js_trim(host), "127.0.0.1" | "localhost" | "::1")
}

fn observability(logs_dir: &std::path::Path) -> Result<ServerObservability, ServerError> {
    Ok(ServerObservability {
        logs_directory_path: trimmed("the log directory", &logs_dir.display().to_string())?,
        local_tracing_enabled: false,
        otlp_traces_url: None,
        otlp_traces_source: None,
        otlp_traces_variable: None,
        otlp_traces_enabled: false,
        otlp_metrics_url: None,
        otlp_metrics_source: None,
        otlp_metrics_variable: None,
        otlp_metrics_enabled: false,
        otlp_logs_url: None,
        otlp_logs_source: None,
        otlp_logs_variable: None,
        otlp_logs_enabled: false,
        relay_tracing_allowed: None,
    })
}

/// The `server.getConfig` and `server.probe` payload: `Schema.Struct({})`, so any JSON object
/// decodes and anything else does not.
#[derive(Debug, serde::Deserialize)]
struct EmptyPayload {}

/// The `subscribeServerConfig` payload: every flag is optional and may be `null`.
#[derive(Debug, Default, serde::Deserialize)]
// The server publishes one static snapshot, so the flags are decoded but not read yet.
#[allow(dead_code)]
#[serde(default, rename_all = "camelCase")]
struct SubscribeServerConfigPayload {
    /// Omit the keybinding snapshot.
    omit_keybindings: Option<bool>,
    /// Send environment themes.
    environment_themes: Option<bool>,
    /// Send usage limit sources.
    usage_limit_sources: Option<bool>,
    /// Send host pressure.
    host_pressure: Option<bool>,
    /// Run the usage limits command.
    usage_limits_command: Option<bool>,
    /// Snapshot workspaces on demand.
    workspace_snapshots_on_demand: Option<bool>,
    /// List provider catalogs on demand.
    provider_catalogs_on_demand: Option<bool>,
    /// Send provider catalog digests.
    provider_catalog_digests: Option<bool>,
    /// Send provider status deltas.
    provider_status_deltas: Option<bool>,
    /// Send model capability profiles.
    model_capability_profiles: Option<bool>,
}

/// The handlers the RPC transport serves: both `server.*` RPCs and the shell snapshot RPCs,
/// which read the projected thread shell state through the SQLite pool.
#[must_use]
pub fn rpc_router(ctx: &Arc<ServerContext>) -> RpcRouter {
    let config_context = Arc::clone(ctx);
    let stream_context = Arc::clone(ctx);
    let unary_shell_context = Arc::clone(ctx);
    let stream_shell_context = Arc::clone(ctx);
    let dispatch_context = Arc::clone(ctx);
    let projection_context = Arc::clone(ctx);
    let titles_context = Arc::clone(ctx);
    let project_context = Arc::clone(ctx);
    let router = RpcRouter::new()
        .typed_unary(
            "server.getConfig",
            move |_context, _payload: EmptyPayload| {
                let ctx = Arc::clone(&config_context);
                async move {
                    match config_value(ctx).await {
                        Ok(value) => Ok(value),
                        Err(error) => Err(rpc_defect(&error)),
                    }
                }
            },
        )
        .typed_unary(
            "server.probe",
            |_context, _payload: EmptyPayload| async move {
                match probe() {
                    Ok(value) => Ok(value),
                    Err(error) => Err(rpc_defect(&error)),
                }
            },
        )
        .typed_stream(
            "subscribeServerConfig",
            move |_context, _payload: SubscribeServerConfigPayload| {
                subscribe_server_config(Arc::clone(&stream_context))
            },
        )
        .typed_unary(
            ORCHESTRATION_GET_ARCHIVED_SHELL_SNAPSHOT,
            move |_context, _payload: EmptyPayload| {
                let ctx = Arc::clone(&unary_shell_context);
                async move {
                    match archived_shell_snapshot_value(&ctx).await {
                        Ok(value) => Ok(value),
                        Err(error) => Err(shell_snapshot_failure(&error)),
                    }
                }
            },
        )
        .typed_stream(
            ORCHESTRATION_SUBSCRIBE_SHELL,
            move |_context, payload: SubscribeShellPayload| {
                subscribe_shell(Arc::clone(&stream_shell_context), &payload)
            },
        )
        .typed_unary(
            ORCHESTRATION_DISPATCH_COMMAND,
            move |_context, command: OrchestrationV2Command| {
                let ctx = Arc::clone(&dispatch_context);
                async move {
                    match serde_json::to_value(&command) {
                        Ok(command) => dispatch_command(&ctx, &command).await,
                        Err(error) => Err(rpc_defect(&ServerError::Json(error))),
                    }
                }
            },
        )
        .typed_unary(
            ORCHESTRATION_GET_THREAD_PROJECTION,
            move |_context, payload: ThreadProjectionPayload| {
                let ctx = Arc::clone(&projection_context);
                async move { get_thread_projection(&ctx, payload).await }
            },
        )
        .typed_unary(
            ORCHESTRATION_GET_THREAD_TITLES,
            move |_context, payload: ThreadTitlesPayload| {
                let ctx = Arc::clone(&titles_context);
                async move { get_thread_titles(&ctx, payload).await }
            },
        )
        .typed_unary(
            PROJECTS_MUTATE,
            move |_context, mutation: ProjectMutationPayload| {
                let ctx = Arc::clone(&project_context);
                async move { mutate_project(&ctx, &mutation).await }
            },
        );
    register_feature_handlers(router, ctx)
}

/// Each feature module's RPCs, in registration order.
fn register_feature_handlers(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let router = crate::handlers_terminal::register(router, ctx);
    let router = crate::handlers_vcs::register(router, ctx);
    let router = crate::handlers_settings::register(router, ctx);
    let router = crate::handlers_lifecycle::register(router, ctx);
    let router = crate::handlers_launch::register(router, ctx);
    let router = crate::handlers_thread_stream::register(router, ctx);
    let router = crate::handlers_checkpoints::register(router, ctx);
    let router = crate::handlers_mcp_config::register(router, ctx);
    let router = crate::handlers_attachments::register(router, ctx);
    let router = crate::handlers_projects_fs::register(router, ctx);
    let router = crate::handlers_orch_queries::register(router, ctx);
    let router = crate::handlers_projects_extra::register(router, ctx);
    let router = crate::handlers_server_diag::register(router, ctx);
    let router = crate::handlers_scheduled_tasks::register(router, ctx);
    let router = crate::handlers_workflows::register(router, ctx);
    let router = crate::handlers_source_control::register(router, ctx);
    let router = crate::handlers_pull_requests::register(router, ctx);
    let router = crate::handlers_issues::register(router, ctx);
    let router = crate::handlers_peer_links::register(router, ctx);
    let router = crate::handlers_preview::register(router, ctx);
    let router = crate::handlers_device::register(router, ctx);
    crate::handlers_subscriptions::register_wave4e(router, ctx)
}

/// `orchestration.getArchivedShellSnapshot`.
pub const ORCHESTRATION_GET_ARCHIVED_SHELL_SNAPSHOT: &str =
    "orchestration.getArchivedShellSnapshot";

/// `orchestration.subscribeShell`.
pub const ORCHESTRATION_SUBSCRIBE_SHELL: &str = "orchestration.subscribeShell";

/// The `orchestration.subscribeShell` payload: `OrchestrationV2SubscribeShellInput`, where every
/// key is `optionalKey`, so a missing key is `None` and an explicit `null` is invalid.
#[derive(Debug, Default, serde::Deserialize)]
// reason: this server has no project enrichment, so `knownProjectIdentities` is decoded unread.
#[allow(dead_code)]
#[serde(rename_all = "camelCase")]
struct SubscribeShellPayload {
    /// Resume after a cursor; a gap the server cannot replay needs `httpSnapshotFallback`.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    after_sequence: Option<NonNegativeInt>,
    /// Answer a missing replay with `snapshot-required` instead of a socket snapshot.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    http_snapshot_fallback: Option<LiteralTrue>,
    /// The project identities the client already has.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    known_project_identities: Option<String>,
    /// Ask for the request completion marker after the snapshot.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    request_completion_marker: Option<bool>,
    /// Omit idle subagent children.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    omit_idle_subagents: Option<bool>,
    /// Omit older settled threads.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    omit_older_settled: Option<bool>,
}

/// What one `orchestration.subscribeShell` request answers with: the items to send and whether the
/// stream stays open afterwards.
struct ShellStreamPlan {
    /// The items in order; the transport sends them one per frame.
    items: Vec<Result<Value, RpcFailure>>,
    /// False when the server ends the stream after `items`.
    stays_open: bool,
}

/// `ws.ts`'s `subscribeOrchestrationV2Shell`: the snapshot path, the resume path and the
/// `snapshot-required` answer, with the completion marker only when the client asked for it.
///
/// `replay` carries the deltas the bus buffered after the client's cursor when its whole gap is
/// buffered; a `None` means the gap has to be caught up with a snapshot.
async fn shell_stream_plan(
    ctx: &ServerContext,
    after_sequence: Option<NonNegativeInt>,
    http_snapshot_fallback: bool,
    wants_marker: bool,
    options: ShellSubscriberOptions,
    replay: Option<Vec<Value>>,
) -> Result<ShellStreamPlan, RpcFailure> {
    let marker = || Ok(json!({ "kind": "synchronized" }));
    let with_marker = |items: Vec<Result<Value, RpcFailure>>| {
        let mut items = items;
        if wants_marker {
            items.push(marker());
        }
        items
    };
    match after_sequence {
        None => {
            let snapshot = subscribe_shell_snapshot(ctx, options).await?;
            Ok(ShellStreamPlan {
                items: with_marker(vec![Ok(snapshot)]),
                stays_open: true,
            })
        }
        Some(cursor) => {
            let head = ctx
                .pool
                .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
                .await
                .map_err(|error| shell_snapshot_failure(&error))?;
            if i64::try_from(cursor.get()).is_ok_and(|cursor| cursor == head) {
                // The cursor missed nothing, so there is nothing to replay and no snapshot to send.
                Ok(ShellStreamPlan {
                    items: if wants_marker {
                        vec![marker()]
                    } else {
                        Vec::new()
                    },
                    stays_open: true,
                })
            } else if let Some(replayed) = replay {
                // The replay buffer holds every delta the cursor missed, so no snapshot is needed.
                let items = replayed.into_iter().map(Ok).collect();
                Ok(ShellStreamPlan {
                    items: with_marker(items),
                    stays_open: true,
                })
            } else if http_snapshot_fallback {
                // A gap older than the replay buffer needs the HTTP snapshot download, and the
                // socket stream ends after asking for it.
                Ok(ShellStreamPlan {
                    items: vec![Ok(json!({ "kind": "snapshot-required" }))],
                    stays_open: false,
                })
            } else {
                let snapshot = subscribe_shell_snapshot(ctx, options).await?;
                Ok(ShellStreamPlan {
                    items: with_marker(vec![Ok(snapshot)]),
                    stays_open: true,
                })
            }
        }
    }
}

/// The first `orchestration.subscribeShell` item: the active shell snapshot, trimmed as asked.
pub(crate) async fn subscribe_shell_snapshot(
    ctx: &ServerContext,
    options: ShellSubscriberOptions,
) -> Result<Value, RpcFailure> {
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    ctx.pool
        .read(move |conn| t3_sqlite::queries::shell::subscribe_shell_snapshot(conn, options, &now))
        .await
        .map(Value::Object)
        .map_err(|error| shell_snapshot_failure(&error))
}

/// `subscribeOrchestrationV2Shell`: the snapshot or the resume answer, then every live delta the
/// bus publishes above the high-water mark, until the client drops the stream (or ends at once for
/// `snapshot-required`).
fn subscribe_shell(
    ctx: Arc<ServerContext>,
    payload: &SubscribeShellPayload,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send + use<> {
    let after_sequence = payload.after_sequence;
    let cursor = after_sequence.map(|cursor| i64::try_from(cursor.get()).unwrap_or(i64::MAX));
    let http_snapshot_fallback = payload.http_snapshot_fallback.is_some();
    let wants_marker = payload.request_completion_marker == Some(true);
    let options = ShellSubscriberOptions {
        omit_idle_subagents: payload.omit_idle_subagents == Some(true),
        omit_older_settled: payload.omit_older_settled == Some(true),
    };
    let bus = Arc::clone(&ctx.shell_bus);
    let live_context = Arc::clone(&ctx);
    futures_util::stream::once(async move {
        // Subscribing first means a delta committed while the snapshot is read still arrives.
        let (buffered, receiver, coverage) = bus.subscribe(cursor.unwrap_or(0)).await;
        let replay = replay_window(&bus, &ctx, &buffered, coverage).await;
        let plan = shell_stream_plan(
            &ctx,
            after_sequence,
            http_snapshot_fallback,
            wants_marker,
            options,
            replay,
        )
        .await;
        let stream: futures_util::stream::BoxStream<'static, Result<Value, RpcFailure>> = match plan
        {
            Ok(plan) => {
                let high_water = shell_stream_high_water(&plan, cursor.unwrap_or(0));
                let items = futures_util::stream::iter(plan.items);
                if plan.stays_open {
                    Box::pin(items.chain(live_shell_items(LiveShellState {
                        receiver,
                        high_water,
                        snapshot_fallback: http_snapshot_fallback,
                        ctx: live_context,
                        options,
                        ended: false,
                    })))
                } else {
                    Box::pin(items)
                }
            }
            Err(failure) => Box::pin(futures_util::stream::iter(vec![Err(failure)])),
        };
        stream
    })
    .flatten()
}

/// The sequence a live stream must exceed: the snapshot's `snapshotSequence` when the plan sent a
/// snapshot, else the last replayed delta's sequence, else the resume cursor.
fn shell_stream_high_water(plan: &ShellStreamPlan, cursor: i64) -> i64 {
    let mut last_sequence = cursor;
    let mut snapshot_sequence = None;
    for item in &plan.items {
        let Ok(item) = item else {
            continue;
        };
        if let Some(sequence) = item.get("sequence").and_then(Value::as_i64) {
            last_sequence = last_sequence.max(sequence);
        }
        if item.get("kind").and_then(Value::as_str) == Some("snapshot") {
            snapshot_sequence = item
                .get("snapshot")
                .and_then(|snapshot| snapshot.get("snapshotSequence"))
                .and_then(Value::as_i64);
        }
    }
    snapshot_sequence.unwrap_or(last_sequence)
}

/// The live-delta half of one `subscribeShell` stream: the subscriber's channel, the high-water
/// mark, and what a lagged answer does.
struct LiveShellState {
    /// The bus channel the stream reads from.
    receiver: tokio::sync::broadcast::Receiver<Value>,
    /// The greatest sequence already covered; deltas at or below it duplicate the snapshot.
    high_water: i64,
    /// A lagged subscriber with this flag set ends with `snapshot-required` instead.
    snapshot_fallback: bool,
    /// The context a lag resnapshot reads through.
    ctx: Arc<ServerContext>,
    /// The snapshot trim options a lag resnapshot reuses.
    options: ShellSubscriberOptions,
    /// Set once the stream has yielded its final item.
    ended: bool,
}

/// The deltas a subscriber's channel carries above the high-water mark; a lagged subscriber reads
/// a fresh snapshot, or with the HTTP fallback set ends with `snapshot-required`.
fn live_shell_items(
    state: LiveShellState,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send + use<> {
    futures_util::stream::unfold(state, |mut state| async move {
        if state.ended {
            return None;
        }
        loop {
            match state.receiver.recv().await {
                Ok(item) => {
                    // Deltas committed while the snapshot was read duplicate the snapshot.
                    if let Some(sequence) = item.get("sequence").and_then(Value::as_i64) {
                        if sequence <= state.high_water {
                            continue;
                        }
                        state.high_water = sequence;
                    }
                    return Some((Ok(item), state));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if state.snapshot_fallback {
                        state.ended = true;
                        return Some((Ok(json!({ "kind": "snapshot-required" })), state));
                    }
                    match subscribe_shell_snapshot(&state.ctx, state.options).await {
                        Ok(snapshot) => {
                            if let Some(sequence) = snapshot
                                .get("snapshot")
                                .and_then(|snapshot| snapshot.get("snapshotSequence"))
                                .and_then(Value::as_i64)
                            {
                                state.high_water = sequence;
                            }
                            return Some((Ok(snapshot), state));
                        }
                        Err(failure) => return Some((Err(failure), state)),
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

/// The deltas to replay for a resuming stream: `None` when the gap needs a snapshot instead.
async fn replay_window(
    bus: &Arc<crate::shell_bus::ShellBus>,
    ctx: &ServerContext,
    buffered: &[Value],
    coverage: crate::shell_bus::ReplayCoverage,
) -> Option<Vec<Value>> {
    if !matches!(coverage, crate::shell_bus::ReplayCoverage::Complete) || buffered.is_empty() {
        return None;
    }
    // The buffer only stands in for a snapshot when it has not fallen behind the projection.
    let head = bus.head_sequence().await?;
    let projected = ctx
        .pool
        .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
        .await
        .ok()?;
    (head >= projected).then(|| buffered.to_vec())
}

/// The archived shell snapshot success value, or the typed error the transport fails the call with.
async fn archived_shell_snapshot_value(ctx: &ServerContext) -> Result<Value, SqliteError> {
    ctx.pool
        .read(|conn| t3_sqlite::queries::shell::archived_shell_snapshot(conn))
        .await
        .map(Value::Object)
}

/// The `OrchestrationV2GetShellSnapshotError` the transport sends when the projection read fails.
fn shell_snapshot_failure(error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetShellSnapshotError",
        "message": ARCHIVED_SNAPSHOT_ERROR_MESSAGE,
        "cause": { "message": error.to_string() },
    }))
}

/// `ws.ts`'s `getOrchestrationV2ArchivedShellSnapshot` error message.
const ARCHIVED_SNAPSHOT_ERROR_MESSAGE: &str = "Failed to load archived thread snapshot";

/// The config with the live `settings.json` and `keybindings.json` overlaid, like TS's
/// service-backed `getConfig`; an unreadable settings file keeps the startup settings.
async fn config_value(ctx: Arc<ServerContext>) -> Result<Value, ServerError> {
    let mut value = serde_json::to_value(&ctx.config).map_err(ServerError::from)?;
    let live_ctx = Arc::clone(&ctx);
    let live = tokio::task::spawn_blocking(move || {
        let keybindings = crate::keybindings::state_wire(&crate::keybindings::read_state(
            &live_ctx.paths.keybindings_config_path,
        ));
        (
            crate::handlers_settings::current_settings(&live_ctx),
            keybindings,
        )
    })
    .await;
    if let (Ok((settings, (keybindings, issues))), Some(config)) = (live, value.as_object_mut()) {
        if let Ok(settings) = settings {
            config.insert("settings".to_owned(), Value::Object(settings));
        }
        config.insert("keybindings".to_owned(), Value::Array(keybindings));
        config.insert("issues".to_owned(), Value::Array(issues));
    }
    // A client never sees a saved secret, whether the settings are live or the startup ones.
    if let Some(Value::Object(settings)) = value.get_mut("settings") {
        *settings = crate::handlers_settings::redact_settings_for_client(settings);
    }
    Ok(value)
}

/// `subscribeServerConfig`: the `snapshot` event, then a stream that stays open (this server has
/// no settings, keybinding or provider changes to publish yet), so dropping it cancels everything.
fn subscribe_server_config(
    ctx: Arc<ServerContext>,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let snapshot = futures_util::stream::once(async move {
        let config = config_value(ctx)
            .await
            .map_err(|error| rpc_defect(&error))?;
        Ok(json!({ "version": 1, "type": "snapshot", "config": config }))
    });
    snapshot.chain(futures_util::stream::pending())
}

/// `serverProbe`: the host clock when the request arrived.
fn probe() -> Result<Value, ServerError> {
    Ok(json!({ "serverTime": now_iso()? }))
}

/// The host clock as an ISO instant (`DateTime.formatIso`).
pub(crate) fn now_iso() -> Result<String, ServerError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|cause| ServerError::Invalid {
            message: "the host clock".to_owned(),
            cause: Box::new(cause),
        })?;
    let millis = i64::try_from(now.as_millis()).map_err(|cause| ServerError::Invalid {
        message: "the host clock".to_owned(),
        cause: Box::new(cause),
    })?;
    Ok(DateTimeUtc::from_epoch_millis(millis)
        .map_err(|cause| ServerError::Invalid {
            message: "the host clock".to_owned(),
            cause: Box::new(cause),
        })?
        .to_iso_string())
}

/// `orchestration.dispatchCommand`.
pub const ORCHESTRATION_DISPATCH_COMMAND: &str = "orchestration.dispatchCommand";

/// `orchestration.getThreadProjection`.
pub const ORCHESTRATION_GET_THREAD_PROJECTION: &str = "orchestration.getThreadProjection";

/// `orchestration.getThreadTitles`.
pub const ORCHESTRATION_GET_THREAD_TITLES: &str = "orchestration.getThreadTitles";

/// `projects.mutate`.
pub const PROJECTS_MUTATE: &str = "projects.mutate";

/// How many id allocations one command's planning may need before the handler gives up.
///
/// The reducer reports one missing id at a time, so a command with many events or effects needs
/// one attempt per id; no command of the contracts needs more than this.
const MAX_PLANNED_IDS: usize = 64;

/// `orchestration.getThreadProjection`'s payload: `OrchestrationV2GetThreadProjectionInput`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ThreadProjectionPayload {
    /// The thread whose projection is read.
    thread_id: ThreadId,
}

/// `orchestration.getThreadTitles`'s payload: `OrchestrationV2GetThreadTitlesInput`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ThreadTitlesPayload {
    /// The threads whose titles are read.
    thread_ids: Vec<ThreadId>,
}

/// `ProjectCreatePayload`: the shape `ProjectService.toProject`'s caller sends.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectCreatePayload {
    /// The command's id.
    command_id: CommandId,
    /// The id the new project takes.
    project_id: ProjectId,
    /// The project's title.
    title: TrimmedNonEmptyString,
    /// Where the project's checkout lives.
    workspace_root: TrimmedNonEmptyString,
    /// Ask for the checkout to be created when it is missing.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    create_workspace_root_if_missing: Option<bool>,
    /// The model selection new threads start with.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    default_model_selection: Option<Value>,
    /// The project's scripts.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    scripts: Option<Value>,
    /// Extra folders, by absolute path.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    tracked_folders: Option<Value>,
}

/// `ProjectUpdatePayload`, plus the folder edits the list-level mutation applies.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectUpdatePayload {
    /// The command's id.
    command_id: CommandId,
    /// The project the command edits.
    project_id: ProjectId,
    /// The new title.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    title: Option<TrimmedNonEmptyString>,
    /// The new checkout root.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    workspace_root: Option<TrimmedNonEmptyString>,
    /// The model selection new threads start with.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    default_model_selection: Option<Value>,
    /// Whether background sync pulls the checkout.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    auto_pull: Option<bool>,
    /// The project's icon override.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    project_icon: Option<Value>,
    /// The project's favicon path; `null` clears the stored one.
    #[serde(default, deserialize_with = "optional_nullable::deserialize")]
    favicon_path: Option<Option<TrimmedNonEmptyString>>,
    /// The env mode new threads start with.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    default_thread_env_mode: Option<Value>,
    /// The project's scripts.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    scripts: Option<Value>,
    /// Extra folders, by absolute path; replaces the whole list.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    tracked_folders: Option<Value>,
    /// Folders to add to the list's own set.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    track_folders: Option<Value>,
    /// Folders to drop from the list's own set.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    untrack_folders: Option<Value>,
    /// Pin the project.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    pinned: Option<bool>,
    /// Archive the project; threads and files are kept.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    archived: Option<bool>,
}

/// `ProjectDeletePayload`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectDeletePayload {
    /// The command's id.
    command_id: CommandId,
    /// The project the command deletes.
    project_id: ProjectId,
    /// Delete even when the project still holds threads.
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    force: Option<bool>,
}

/// `ProjectMutation`: the three project commands as the contracts' union shapes them.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "type")]
pub(crate) enum ProjectMutationPayload {
    /// `project.create`.
    #[serde(rename = "project.create")]
    Create(Box<ProjectCreatePayload>),
    /// `project.update`.
    #[serde(rename = "project.update")]
    Update(Box<ProjectUpdatePayload>),
    /// `project.delete`.
    #[serde(rename = "project.delete")]
    Delete(ProjectDeletePayload),
}

impl ProjectMutationPayload {
    /// The `commandId` a rejection is answered with.
    fn command_id(&self) -> &str {
        match self {
            Self::Create(payload) => payload.command_id.as_str(),
            Self::Update(payload) => payload.command_id.as_str(),
            Self::Delete(payload) => payload.command_id.as_str(),
        }
    }

    /// The project the command targets.
    fn project_id(&self) -> &str {
        match self {
            Self::Create(payload) => payload.project_id.as_str(),
            Self::Update(payload) => payload.project_id.as_str(),
            Self::Delete(payload) => payload.project_id.as_str(),
        }
    }

    /// The checkout root the command names, if it names one: a `project.create` always does, an
    /// update does when the client moves the project, and `read_project_state` loads the root's
    /// active owner so the reducer rejects a move onto another project's root.
    fn workspace_root(&self) -> Option<&str> {
        match self {
            Self::Create(payload) => Some(payload.workspace_root.as_str()),
            Self::Update(payload) => payload
                .workspace_root
                .as_ref()
                .map(TrimmedNonEmptyString::as_str),
            Self::Delete(_) => None,
        }
    }

    /// The `ProjectCommand` the reducer plans: a `project.update` mutation is the `project.meta.update`
    /// command, every other mutation keeps its own type.
    fn command(&self) -> Value {
        match self {
            Self::Create(payload) => {
                let mut command = json!({
                    "type": "project.create",
                    "commandId": payload.command_id.as_str(),
                    "projectId": payload.project_id.as_str(),
                    "title": payload.title.as_str(),
                    "workspaceRoot": payload.workspace_root.as_str(),
                    "createWorkspaceRootIfMissing": payload
                        .create_workspace_root_if_missing
                        .unwrap_or(false),
                });
                // Absent keys stay absent, so the planner applies the TS defaults (`scripts ?? []`).
                for (key, value) in [
                    ("defaultModelSelection", &payload.default_model_selection),
                    ("scripts", &payload.scripts),
                    ("trackedFolders", &payload.tracked_folders),
                ] {
                    if let (Some(value), Some(command)) = (value, command.as_object_mut()) {
                        command.insert(key.to_owned(), value.clone());
                    }
                }
                command
            }
            Self::Update(payload) => {
                let mut command = Map::new();
                command.insert(
                    "type".to_owned(),
                    Value::String("project.meta.update".to_owned()),
                );
                command.insert(
                    "commandId".to_owned(),
                    Value::String(payload.command_id.as_str().to_owned()),
                );
                command.insert(
                    "projectId".to_owned(),
                    Value::String(payload.project_id.as_str().to_owned()),
                );
                optional_field(
                    &mut command,
                    "title",
                    payload.title.as_ref().map(string_field),
                );
                optional_field(
                    &mut command,
                    "workspaceRoot",
                    payload.workspace_root.as_ref().map(string_field),
                );
                optional_field(
                    &mut command,
                    "defaultModelSelection",
                    payload.default_model_selection.clone(),
                );
                optional_field(&mut command, "autoPull", payload.auto_pull.map(Value::Bool));
                optional_field(&mut command, "projectIcon", payload.project_icon.clone());
                // A `null` favicon path clears the stored one, so it travels as an explicit null.
                match payload.favicon_path.as_ref() {
                    Some(Some(value)) => {
                        command.insert("faviconPath".to_owned(), string_field(value));
                    }
                    Some(None) => {
                        command.insert("faviconPath".to_owned(), Value::Null);
                    }
                    None => {}
                }
                optional_field(
                    &mut command,
                    "defaultThreadEnvMode",
                    payload.default_thread_env_mode.clone(),
                );
                optional_field(&mut command, "scripts", payload.scripts.clone());
                optional_field(
                    &mut command,
                    "trackedFolders",
                    payload.tracked_folders.clone(),
                );
                // The list-level mutation's folder edits reach the project's own list.
                optional_field(&mut command, "trackFolders", payload.track_folders.clone());
                optional_field(
                    &mut command,
                    "untrackFolders",
                    payload.untrack_folders.clone(),
                );
                optional_field(&mut command, "pinned", payload.pinned.map(Value::Bool));
                optional_field(&mut command, "archived", payload.archived.map(Value::Bool));
                Value::Object(command)
            }
            Self::Delete(payload) => json!({
                "type": "project.delete",
                "commandId": payload.command_id.as_str(),
                "projectId": payload.project_id.as_str(),
                "force": payload.force.unwrap_or(false),
            }),
        }
    }
}

/// Copies `value` onto `command` when the client sent the key; an explicit `null` travels as `null`.
fn optional_field(command: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        command.insert(key.to_owned(), value);
    }
}

/// A trimmed string field as the JSON string the reducer reads.
fn string_field(value: &TrimmedNonEmptyString) -> Value {
    Value::String(value.as_str().to_owned())
}

/// The thread a command's events land under.
fn command_thread_id(command: &Value) -> Option<&str> {
    command.as_object()?.iter().find_map(|(key, value)| {
        [
            "threadId",
            "targetThreadId",
            "sourceThreadId",
            "parentThreadId",
        ]
        .contains(&key.as_str())
        .then(|| value.as_str())?
    })
}

/// A field the command must carry as a string, named in the failure the way the reducer names it.
fn required_string(command: &Value, key: &str) -> Result<String, ServerError> {
    command
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| missing_command_field(key))
}

/// The failure of a command that does not carry one of its required string fields.
fn missing_command_field(key: &str) -> ServerError {
    ServerError::Invalid {
        message: format!("the command's {key}"),
        cause: Box::new(std::io::Error::other(format!(
            "the command carries no {key}"
        ))),
    }
}

/// Plans one command, allocating each id the reducer reports missing: a command whose event count
/// differs from its effect count only plans once both batches reach the counts it emits.
fn plan_command(
    state: &ThreadState,
    command: &Value,
    now: &str,
    workspace_cwd: Option<&str>,
) -> Result<Decision, OrchestratorError> {
    let decision = plan_with_ids(state, workspace_cwd, now, |state, context| {
        decide(state, command, context).map(Some)
    })?
    .ok_or_else(|| OrchestratorError::Unsupported {
        command_type: String::new(),
        detail: "no plan".to_owned(),
    })?;
    Ok(decision)
}

/// Plans with a planner that reports missing ids, allocating each one it names.
fn plan_with_ids(
    state: &ThreadState,
    workspace_cwd: Option<&str>,
    now: &str,
    plan: impl Fn(&ThreadState, &ReducerContext) -> Result<Option<Decision>, OrchestratorError>,
) -> Result<Option<Decision>, OrchestratorError> {
    let mut event_ids = Vec::new();
    let mut effect_ids = Vec::new();
    for _attempt in 0..MAX_PLANNED_IDS {
        let context = ReducerContext {
            now: now.to_owned(),
            event_ids: event_ids.clone(),
            effect_ids: effect_ids.clone(),
            provider_drivers: t3_provider::registry::provider_drivers(),
            workspace_cwd: workspace_cwd.map(str::to_owned),
        };
        match plan(state, &context) {
            Ok(decision) => return Ok(decision),
            // Only the two id shapes read this way; every other failure is the command's own.
            Err(OrchestratorError::MissingContext(detail)) => {
                if detail.starts_with("event id #") {
                    event_ids.push(planned_id()?);
                } else if detail.starts_with("effect id #") {
                    effect_ids.push(planned_id()?);
                } else {
                    return Err(OrchestratorError::MissingContext(detail));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(OrchestratorError::MissingContext(
        "an id count the command's events fit".to_owned(),
    ))
}

/// Starts the thread's next queued run as a system decision (`startNextQueuedRun`): plans it,
/// commits it through the event sink under the dispatch lock, publishes the thread's shell items
/// and wakes the EffectWorker loops. A failure is reported as text; the caller only logs it.
pub(crate) async fn start_next_queued_run(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<(), String> {
    let _dispatch = ctx.shell_bus.dispatch().await;
    let thread_id = thread_id.to_owned();
    let state = ThreadState {
        thread: planning_projection(ctx, &thread_id)
            .await
            .map_err(|failure| format!("{failure:?}"))?,
    };
    let now = now_iso().map_err(|error| error.to_string())?;
    let Some(plan) = plan_with_ids(&state, None, &now, |state, context| {
        t3_orchestrator::reducer::start_next_queued_run(state, context)
    })
    .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let Some(effect) = plan.effects.first() else {
        return Ok(());
    };
    let command_id = effect
        .get("commandId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "the planned queued start carries no command id".to_string())?;
    let thread_id = effect
        .get("threadId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(thread_id);
    let committed = ctx
        .pool
        .write(move |conn| {
            let committed_after = t3_sqlite::queries::shell::latest_application_sequence(conn)?;
            let outcome = t3_orchestrator::event_sink::commit_command(
                conn,
                &CommitCommandInput {
                    command_id,
                    thread_id: thread_id.clone(),
                    command_type: "message.dispatch".to_owned(),
                    accepted_at: now.clone(),
                    events: plan.events.clone(),
                    effects: plan.effects.clone(),
                },
                &now,
            )
            .map_err(|error| sink_write_failure(&error))?;
            let items = if outcome.committed {
                let sequence = outcome
                    .stored_events
                    .last()
                    .map_or(outcome.receipt.result_sequence, |stored| stored.sequence);
                t3_sqlite::queries::shell::thread_shells(conn, std::slice::from_ref(&thread_id))?
                    .into_iter()
                    .map(|shell| thread_shell_item(&shell, sequence))
                    .collect::<Vec<Value>>()
            } else {
                Vec::new()
            };
            Ok((committed_after, items))
        })
        .await
        .map_err(|error: SqliteError| error.to_string())?;
    let (committed_after, items) = committed;
    ctx.shell_bus
        .publish_after(Some(committed_after), &items)
        .await;
    ctx.effects_available.notify_waiters();
    Ok(())
}

/// One planned id: an allocator failure reads like a context failure the reducer reports.
fn planned_id() -> Result<String, OrchestratorError> {
    crate::bootstrap::uuid_v4().map_err(|error| OrchestratorError::InvalidInput(error.to_string()))
}

/// Plans one project command, whose single event needs one id.
fn plan_project_command(
    state: &ProjectState,
    command: &Value,
    now: &str,
) -> Result<Value, ProjectCommandError> {
    let event_id = planned_id().map_err(|_| ProjectCommandError::MissingEventId)?;
    let context = ReducerContext {
        now: now.to_owned(),
        event_ids: vec![event_id],
        effect_ids: Vec::new(),
        provider_drivers: BTreeMap::new(),
        workspace_cwd: None,
    };
    decide_project(
        &ReducerProjectState {
            project: state.project.clone(),
            workspace_owner: state.workspace_owner.clone(),
        },
        command,
        &context,
    )
}

/// `ws.ts`'s `dispatchCommand`: plan under the dispatch lock, commit through the sink, then publish
/// the affected thread's shell delta to every open `subscribeShell` stream.
pub(crate) async fn dispatch_command(
    ctx: &ServerContext,
    command: &Value,
) -> Result<Value, RpcFailure> {
    // One command at a time, so two commits never interleave their sequences.
    let _dispatch = ctx.shell_bus.dispatch().await;
    let command_id = required_string(command, "commandId").map_err(|error| rpc_defect(&error))?;
    let command_type = required_string(command, "type").map_err(|error| rpc_defect(&error))?;
    let thread_id = command_thread_id(command)
        .map(str::to_owned)
        .ok_or_else(|| rpc_defect(&missing_command_field("threadId")))?;
    let state = ThreadState {
        thread: planning_projection(ctx, &thread_id).await?,
    };
    let workspace_cwd = project_workspace_root(ctx, state.thread.as_ref()).await?;
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let plan = match plan_command(&state, command, &now, workspace_cwd.as_deref()) {
        Ok(decision) => decision,
        // A command this port does not plan commits nothing, so the client may fix it and resend.
        Err(error @ OrchestratorError::Unsupported { .. }) => {
            return Err(RpcFailure::Fail(dispatch_command_error(
                &command_id,
                &command_type,
                &error,
            )));
        }
        Err(error) => {
            let rejected = ctx
                .pool
                .write({
                    let thread_id = thread_id.clone();
                    let now = now.clone();
                    let command_id = command_id.clone();
                    let command_type = command_type.clone();
                    let error = error.clone();
                    move |conn| {
                        t3_orchestrator::event_sink::commit_rejected_command(
                            conn,
                            &RejectedCommandInput {
                                command_id: command_id.clone(),
                                thread_id: thread_id.clone(),
                                command_type: command_type.clone(),
                                rejected_at: now,
                                error: error.receipt_error(),
                            },
                        )
                        .map_err(|error| sink_write_failure(&error))
                    }
                })
                .await
                .map_err(|error: SqliteError| dispatch_failure(&error))?;
            // A command id already stored answers with its own receipt, like the sink's replay path.
            if rejected.status == "accepted" {
                return dispatch_result(rejected.result_sequence);
            }
            return Err(RpcFailure::Fail(dispatch_command_error(
                &command_id,
                &command_type,
                &error,
            )));
        }
    };
    let committed = ctx
        .pool
        .write(move |conn| {
            let committed_after = t3_sqlite::queries::shell::latest_application_sequence(conn)?;
            let outcome = t3_orchestrator::event_sink::commit_command(
                conn,
                &CommitCommandInput {
                    command_id: command_id.clone(),
                    thread_id: thread_id.clone(),
                    command_type: command_type.clone(),
                    accepted_at: now.clone(),
                    events: plan.events.clone(),
                    effects: plan.effects.clone(),
                },
                &now,
            )
            .map_err(|error| sink_write_failure(&error))?;
            // A replayed command already published its deltas, so it publishes nothing again.
            let items = if outcome.committed {
                let sequence = outcome
                    .stored_events
                    .last()
                    .map_or(outcome.receipt.result_sequence, |stored| stored.sequence);
                t3_sqlite::queries::shell::thread_shells(conn, std::slice::from_ref(&thread_id))?
                    .into_iter()
                    .map(|shell| thread_shell_item(&shell, sequence))
                    .collect::<Vec<Value>>()
            } else {
                Vec::new()
            };
            Ok((outcome.receipt.result_sequence, committed_after, items))
        })
        .await
        .map_err(|error: SqliteError| dispatch_failure(&error))?;
    let (sequence, committed_after, items) = committed;
    ctx.shell_bus
        .publish_after(Some(committed_after), &items)
        .await;
    ctx.effects_available.notify_waiters();
    dispatch_result(sequence)
}

/// The workspace a run of the thread works in when it has no worktree: its project's root.
async fn project_workspace_root(
    ctx: &ServerContext,
    projection: Option<&Map<String, Value>>,
) -> Result<Option<String>, RpcFailure> {
    let Some(project_id) = projection
        .and_then(|projection| projection.get("thread"))
        .and_then(|thread| thread.get("projectId"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let row = ctx
        .pool
        .read(move |conn| t3_sqlite::queries::projects::read_project_row(conn, &project_id))
        .await
        .map_err(|error: SqliteError| dispatch_failure(&error))?;
    Ok(row.and_then(|row| {
        row.get("workspaceRoot")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }))
}

/// The projection a command plans against: TS `getThreadRecords`, which reads no fork history.
async fn planning_projection(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<Option<Map<String, Value>>, RpcFailure> {
    let thread_id = thread_id.to_owned();
    ctx.pool
        .read(move |conn| {
            t3_sqlite::queries::thread_detail::load_thread_projection(
                conn,
                &thread_id,
                t3_sqlite::queries::thread_detail::MissingForkSource::LocalOnly,
            )
        })
        .await
        .map_err(|error: SqliteError| dispatch_failure(&error))
}

/// `shellStreamItemFromThreadShell`: an archived thread's shell is its removal, otherwise its delta.
pub(crate) fn thread_shell_item(shell: &Value, sequence: i64) -> Value {
    let archived = shell
        .get("archivedAt")
        .is_some_and(serde_json::Value::is_string);
    let thread_id = shell.get("id").and_then(Value::as_str).unwrap_or_default();
    if archived {
        json!({
            "kind": "thread.removed",
            "sequence": sequence,
            "location": "active",
            "threadId": thread_id,
        })
    } else {
        json!({
            "kind": "thread.updated",
            "sequence": sequence,
            "location": "active",
            "thread": shell,
        })
    }
}

/// The `OrchestrationV2DispatchCommandResult` of one committed or replayed command.
fn dispatch_result(sequence: i64) -> Result<Value, RpcFailure> {
    let sequence = u64::try_from(sequence).map_err(|cause| ServerError::Invalid {
        message: "the committed sequence".to_owned(),
        cause: Box::new(cause),
    });
    let sequence = sequence.map_err(|error| rpc_defect(&error))?;
    Ok(json!({ "sequence": sequence }))
}

/// `OrchestrationV2DispatchCommandError`: the rejection a dispatch answers with.
fn dispatch_command_error(
    command_id: &str,
    command_type: &str,
    error: &OrchestratorError,
) -> Value {
    // ws.ts wraps every cause in OrchestrationV2DispatchCommandError; userFacingDispatchErrorMessage
    // picks the last non-generic message along the cause chain (a dispatch error's cause text).
    let detail = match error {
        OrchestratorError::Dispatch { cause, .. } => cause.trim().to_owned(),
        other => other.message(),
    };
    let detail = Some(detail).filter(|text| {
        !text.is_empty()
            && !GENERIC_DISPATCH_PREFIXES
                .iter()
                .any(|prefix| text.starts_with(prefix))
    });
    let mut failure = Map::new();
    failure.insert(
        "_tag".to_owned(),
        Value::String("OrchestrationV2DispatchCommandError".to_owned()),
    );
    failure.insert("commandId".to_owned(), Value::String(command_id.to_owned()));
    failure.insert(
        "commandType".to_owned(),
        Value::String(command_type.to_owned()),
    );
    failure.insert(
        "message".to_owned(),
        Value::String(
            detail
                .clone()
                .unwrap_or_else(|| "Failed to dispatch orchestration V2 command".to_owned()),
        ),
    );
    if let Some(detail) = detail {
        failure.insert("detail".to_owned(), Value::String(detail));
    }
    failure.insert(
        "cause".to_owned(),
        json!({ "_tag": error.tag(), "message": error.message() }),
    );
    Value::Object(failure)
}

/// `UserFacingErrors.ts` `GENERIC_ERROR_PREFIXES`: messages that never become the detail.
const GENERIC_DISPATCH_PREFIXES: [&str; 3] = [
    "Failed to dispatch orchestration V2 command",
    "Failed to dispatch orchestration command ",
    "Provider adapter failed while dispatching orchestration command ",
];

/// A projection read failure the dispatch answers as its own typed error.
fn dispatch_failure(error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2DispatchCommandError",
        "message": "Failed to load orchestration projection",
        "cause": { "message": error.to_string() },
    }))
}

/// A rejected receipt the event sink refused to store: the write failed, so nothing committed.
pub(crate) fn sink_write_failure(error: &EventSinkError) -> SqliteError {
    SqliteError::InvalidColumn {
        column: "orchestration_command_receipts".to_owned(),
        reason: error.to_string(),
    }
}

/// `ws.ts`'s `projects.mutate`: plan the project command, commit it through the sink, and answer
/// with the project the projection now holds.
pub(crate) async fn mutate_project(
    ctx: &ServerContext,
    mutation: &ProjectMutationPayload,
) -> Result<Value, RpcFailure> {
    // One command at a time, so a project's sequences are never interleaved by another command.
    let _dispatch = ctx.shell_bus.dispatch().await;
    let command_id = mutation.command_id().to_owned();
    let project_id = mutation.project_id().to_owned();
    let workspace_root = mutation.workspace_root().map(str::to_owned);
    let read = {
        let project_id = project_id.clone();
        let command_id = command_id.clone();
        let workspace_root = workspace_root.clone();
        move |conn: &mut rusqlite::Connection| {
            let state = t3_sqlite::queries::projects::read_project_state(
                conn,
                &project_id,
                workspace_root.as_deref(),
            )?;
            let receipt = t3_sqlite::queries::projects::read_project_receipt(conn, &command_id)?;
            Ok::<(ProjectState, Option<(i64, String)>), SqliteError>((state, receipt))
        }
    };
    let (state, receipt) = ctx
        .pool
        .read(read)
        .await
        .map_err(|error| project_mutation_failure(&command_id, &error))?;
    // A command id this server already accepted answers with the project it committed.
    if receipt.is_some_and(|(_, status)| status == "accepted") {
        return committed_project(ctx, &command_id, &project_id).await;
    }
    let command = mutation.command();
    let now = now_iso().map_err(|error| rpc_defect(&error))?;
    let planned = plan_project_command(&state, &command, &now);
    let planned = match planned {
        Ok(event) => event,
        Err(error) => {
            let rejected_at = now.clone();
            let message = error.message();
            let answer = message.clone();
            let receipt = json!({
                "commandId": command_id.clone(),
                "aggregateId": project_id.clone(),
                "type": command.get("type").and_then(Value::as_str),
            });
            ctx.pool
                .write(move |conn| {
                    t3_sqlite::queries::projects::commit_rejected_project_event(
                        conn,
                        &receipt,
                        &message,
                        &rejected_at,
                    )
                })
                .await
                .map_err(|error| project_mutation_failure(&command_id, &error))?;
            return Err(RpcFailure::Fail(project_mutation_error(
                &command_id,
                &answer,
            )));
        }
    };
    let project_id = project_id.clone();
    let committed = ctx
        .pool
        .write(move |conn| {
            // Read the high-water before appending, so the bus knows which sequences are new.
            let committed_after = t3_sqlite::queries::shell::latest_application_sequence(conn)?;
            let commit = t3_sqlite::queries::projects::commit_project_event(conn, &planned)?;
            let value = committed_project_value(conn, &project_id)?;
            // A replayed command already published its delta, so it publishes nothing again.
            let items = if commit.committed {
                vec![project_shell_item(
                    conn,
                    &planned,
                    &project_id,
                    commit.sequence,
                )?]
            } else {
                Vec::new()
            };
            Ok((value, committed_after, items))
        })
        .await
        .map_err(|error: SqliteError| project_mutation_failure(&command_id, &error))?;
    let (value, committed_after, items) = committed;
    ctx.shell_bus
        .publish_after(Some(committed_after), &items)
        .await;
    Ok(value)
}

/// `ws.ts`'s `projectItem`: a committed project's shell delta, or its removal when the project is
/// gone from the shell list.
fn project_shell_item(
    conn: &rusqlite::Connection,
    event: &Value,
    project_id: &str,
    sequence: i64,
) -> Result<Value, SqliteError> {
    let removed = || {
        json!({
            "kind": "project.removed",
            "sequence": sequence,
            "projectId": project_id,
        })
    };
    if event.get("type").and_then(Value::as_str) == Some("project.deleted") {
        return Ok(removed());
    }
    let shell = t3_sqlite::queries::projects::list_project_shells(conn)?
        .into_iter()
        .find(|shell| shell.get("id").and_then(Value::as_str) == Some(project_id));
    Ok(shell.map_or_else(removed, |shell| {
        json!({
            "kind": "project.updated",
            "sequence": sequence,
            "project": shell,
        })
    }))
}

/// Reads one project row and builds the `Project` wire object.
fn committed_project_value(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> Result<Value, SqliteError> {
    let row = t3_sqlite::queries::projects::read_project_row(conn, project_id)?;
    let row = row.ok_or_else(|| SqliteError::InvalidColumn {
        column: "project_id".to_owned(),
        reason: "the accepted project command produced no project row".to_owned(),
    })?;
    Ok(project_wire(&row))
}

/// The project a replayed command committed, read outside the write transaction.
async fn committed_project(
    ctx: &ServerContext,
    command_id: &str,
    project_id: &str,
) -> Result<Value, RpcFailure> {
    let project_id = project_id.to_owned();
    ctx.pool
        .read(move |conn| committed_project_value(conn, &project_id))
        .await
        .map_err(|error| project_mutation_failure(command_id, &error))
}

/// `ProjectService.toProject`: the stored row under the `Project` wire key order.
fn project_wire(row: &Map<String, Value>) -> Value {
    let field = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    // This server holds no enrichment, so a repository identity is always absent.
    let values: [(&str, Value); 16] = [
        ("id", field("projectId")),
        ("title", field("title")),
        ("workspaceRoot", field("workspaceRoot")),
        ("repositoryIdentity", Value::Null),
        ("faviconPath", field("faviconPath")),
        ("projectIcon", field("projectIcon")),
        ("defaultModelSelection", field("defaultModelSelection")),
        ("defaultThreadEnvMode", field("defaultThreadEnvMode")),
        ("autoPull", field("autoPull")),
        ("scripts", field("scripts")),
        ("trackedFolders", field("trackedFolders")),
        ("pinnedAt", field("pinnedAt")),
        ("archivedAt", field("archivedAt")),
        ("createdAt", field("createdAt")),
        ("updatedAt", field("updatedAt")),
        ("deletedAt", field("deletedAt")),
    ];
    let project: Map<String, Value> = values
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    Value::Object(project)
}

/// `ProjectMutationError`: the answer a failed `projects.mutate` gives.
fn project_mutation_error(command_id: &str, message: &str) -> Value {
    json!({
        "_tag": "ProjectMutationError",
        "commandId": command_id,
        "message": message,
    })
}

/// The failure `projects.mutate` answers a projection read or write failure with.
fn project_mutation_failure(command_id: &str, error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "ProjectMutationError",
        "commandId": command_id,
        "message": "Failed to mutate project.",
        "cause": { "message": error.to_string() },
    }))
}
/// `orchestration.getThreadProjection`: the `OrchestrationV2ThreadProjection` of one thread.
async fn get_thread_projection(
    ctx: &ServerContext,
    payload: ThreadProjectionPayload,
) -> Result<Value, RpcFailure> {
    let thread_id = payload.thread_id.as_str().to_owned();
    let projection = ctx
        .pool
        .read({
            let thread_id = thread_id.clone();
            move |conn| {
                t3_sqlite::queries::thread_detail::load_thread_projection(
                    conn,
                    &thread_id,
                    t3_sqlite::queries::thread_detail::MissingForkSource::Fail,
                )
            }
        })
        .await
        .map_err(|error| thread_projection_failure(&thread_id, &error))?;
    projection
        .map(Value::Object)
        .ok_or_else(|| thread_projection_failure(&thread_id, &projection_missing()))
}

/// The thread projection of `thread_id`, failing like `orchestration.getThreadProjection`.
pub(crate) async fn load_projection(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<Value, RpcFailure> {
    let owned = thread_id.to_owned();
    let projection = ctx
        .pool
        .read(move |conn| {
            t3_sqlite::queries::thread_detail::load_thread_projection(
                conn,
                &owned,
                t3_sqlite::queries::thread_detail::MissingForkSource::Fail,
            )
        })
        .await
        .map_err(|error| thread_projection_failure(thread_id, &error))?;
    projection
        .map(Value::Object)
        .ok_or_else(|| thread_projection_failure(thread_id, &projection_missing()))
}

/// The `OrchestrationV2GetThreadProjectionError` of a thread this server holds no projection for.
fn thread_projection_failure(thread_id: &str, error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetThreadProjectionError",
        "threadId": thread_id,
        "message": format!("Failed to load orchestration V2 thread {thread_id}"),
        "cause": { "message": error.to_string() },
    }))
}

/// The failure of a thread with no projection row.
fn projection_missing() -> SqliteError {
    SqliteError::InvalidColumn {
        column: "thread_id".to_owned(),
        reason: "no orchestration projection exists for this thread".to_owned(),
    }
}

/// `orchestration.getThreadTitles`: the titles of the requested threads that exist.
async fn get_thread_titles(
    ctx: &ServerContext,
    payload: ThreadTitlesPayload,
) -> Result<Value, RpcFailure> {
    let ids: Vec<String> = payload
        .thread_ids
        .iter()
        .map(std::convert::AsRef::as_ref)
        .map(str::to_owned)
        .collect();
    ctx.pool
        .read(move |conn| t3_sqlite::queries::thread_detail::thread_titles(conn, &ids))
        .await
        .map(Value::Object)
        .map_err(|error| thread_titles_failure(&error))
}

/// `ws.ts`'s `getThreadTitles` error: `OrchestrationV2GetShellSnapshotError`.
fn thread_titles_failure(error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetShellSnapshotError",
        "message": "Failed to load thread titles",
        "cause": { "message": error.to_string() },
    }))
}

/// An unexpected handler failure: the transport encodes it as a `Die` cause.
pub(crate) fn rpc_defect(error: &ServerError) -> RpcFailure {
    RpcFailure::Die(json!({ "message": error.to_string() }))
}

#[cfg(test)]
mod tests {
    use t3_contracts::server::ServerConfig;
    use t3_rpc::auth::AuthSession;
    use t3_rpc::server::RpcHandler;
    use t3_rpc::server::RpcRequestContext;

    use super::*;

    /// Golden fixtures live in `rust/golden`, relative to this crate.
    fn golden_path(relative: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden")
            .join(relative)
    }

    fn copy_database() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::copy(
            golden_path("sqlite/wave1b_queries.sqlite"),
            dir.path().join("statev2.sqlite"),
        )
        .expect("copy golden database");
        dir
    }

    fn config_inputs(home: &std::path::Path) -> ConfigInputs {
        ConfigInputs {
            environment_id: EnvironmentId::decode("env-1").expect("environment id"),
            host: "127.0.0.1".to_owned(),
            desktop: true,
            cwd: "/tmp/t3".to_owned(),
            keybindings_config_path: home.join("keybindings.json"),
            logs_dir: home.join("logs"),
            database_migration: Some(131),
        }
    }

    fn context() -> (tempfile::TempDir, Arc<ServerContext>) {
        let dir = copy_database();
        let pool = Arc::new(
            SqlitePool::open(dir.path().join("statev2.sqlite"), 2).expect("open golden pool"),
        );
        let config = build_server_config(&config_inputs(dir.path())).expect("server config");
        let ctx = Arc::new(ServerContext {
            pool,
            config,
            paths: crate::bootstrap::derive_server_paths(dir.path()),
            desktop_readiness_secret: Some("secret".to_owned()),
            shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
            terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
            effects_available: Arc::new(tokio::sync::Notify::new()),
            asset_signing_key: Arc::new(std::sync::OnceLock::new()),
            web_dist: None,
            preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
            device_state: Arc::new(crate::handlers_device::DeviceState::default()),
            guest_signing_key: Arc::new(std::sync::OnceLock::new()),
            peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
        });
        (dir, ctx)
    }

    fn request_context(payload: Value) -> RpcRequestContext {
        RpcRequestContext {
            session: Arc::new(AuthSession {
                session_id: "session-1".to_owned(),
                subject: "desktop-bootstrap".to_owned(),
                scopes: Vec::new(),
                expires_at_ms: 0,
            }),
            payload,
            headers: Vec::new(),
        }
    }

    fn unary(
        router: &RpcRouter,
        method: &str,
    ) -> Arc<dyn Fn(RpcRequestContext) -> t3_rpc::server::UnaryFuture + Send + Sync + 'static> {
        match router.get(method).expect("handler") {
            RpcHandler::Unary(handler) => Arc::clone(handler),
            RpcHandler::Stream(_) => panic!("{method} is not unary"),
        }
    }

    fn stream(
        router: &RpcRouter,
        method: &str,
        payload: Value,
    ) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Unpin {
        match router.get(method).expect("handler") {
            RpcHandler::Stream(handler) => handler(request_context(payload)),
            RpcHandler::Unary(_) => panic!("{method} is not a stream"),
        }
    }

    #[tokio::test]
    async fn the_config_value_decodes_as_a_server_config() {
        let (dir, ctx) = context();
        let value = serde_json::to_value(&ctx.config).expect("encode config");
        let decoded: ServerConfig = serde_json::from_value(value.clone()).expect("decode config");
        assert_eq!(decoded, ctx.config, "case server.getConfig round-trips");
        assert_eq!(
            value["environment"]["orchestrationProtocolVersion"], 2,
            "case orchestration protocol version"
        );
        assert_eq!(
            value["environment"]["databaseMigration"], 131,
            "case database migration"
        );
        assert_eq!(
            value["environment"]["capabilities"],
            json!({ "repositoryIdentity": false }),
            "case required capability only"
        );
        assert_eq!(
            value["auth"]["policy"], "desktop-managed-local",
            "case desktop auth policy"
        );
        assert_eq!(
            value["auth"]["sessionMethods"],
            json!(["bearer-access-token"]),
            "case session methods"
        );
        assert_eq!(
            value["availableEditors"],
            json!([]),
            "case available editors"
        );
        assert!(
            value.get("shellThreadFamilies").is_none(),
            "case optional feature flags stay omitted"
        );
        assert_eq!(
            value["observability"]["logsDirectoryPath"],
            json!(dir.path().join("logs").display().to_string()),
            "case observability log directory"
        );
        assert!(
            value["settings"].as_object().is_some_and(|s| !s.is_empty()),
            "case default settings are present"
        );

        let remote = build_server_config(&ConfigInputs {
            host: "0.0.0.0".to_owned(),
            desktop: false,
            ..config_inputs(dir.path())
        })
        .expect("remote config");
        assert_eq!(
            serde_json::to_value(&remote.auth).expect("encode auth")["policy"],
            "remote-reachable",
            "case remote auth policy"
        );
        let loopback = build_server_config(&ConfigInputs {
            host: "127.0.0.1".to_owned(),
            desktop: false,
            ..config_inputs(dir.path())
        })
        .expect("loopback config");
        assert_eq!(
            serde_json::to_value(&loopback.auth).expect("encode auth")["policy"],
            "loopback-browser",
            "case loopback auth policy"
        );
    }

    /// Every method the server registers, sorted like `RpcRouter::methods`.
    const EXPECTED_RPC_METHODS: &[&str] = &[
        "agentFeedback.answerRequest",
        "agentSessions.import",
        "agentSessions.scan",
        "assets.createUrl",
        "assets.persistChatAttachments",
        "attachments.createUploadUrl",
        "attachments.delete",
        "cloud.getRelayClientStatus",
        "cloud.installRelayClient",
        "device.action",
        "device.close",
        "device.configure",
        "device.detail",
        "device.easAccount",
        "device.list",
        "device.open",
        "device.shutdown",
        "device.simlockIdentity",
        "device.testHost",
        "filesystem.browse",
        "filesystem.getMetadata",
        "git.preparePullRequestThread",
        "git.resolvePullRequest",
        "git.runStackedAction",
        "guestShare.create",
        "issueTrackers.bindProject",
        "issueTrackers.connect",
        "issueTrackers.list",
        "issues.candidates",
        "issues.comment",
        "issues.comments",
        "issues.create",
        "issues.detail",
        "issues.linkedThreads",
        "issues.list",
        "issues.react",
        "issues.setState",
        "issues.templates",
        "issues.update",
        "mcpApps.callTool",
        "mcpApps.readResource",
        "mcpApps.toolInfo",
        "mcpApps.updateModelContext",
        "mcpGateway.serverIcons",
        "mcpGateway.servers",
        "mcpGateway.signIn.complete",
        "mcpGateway.signIn.start",
        "mcpGateway.signOut",
        "orchestration.dispatchCommand",
        "orchestration.forceStopThread",
        "orchestration.getArchivedShellSnapshot",
        "orchestration.getFullThreadDiff",
        "orchestration.getNativeChildWork",
        "orchestration.getOlderSettledThreads",
        "orchestration.getThreadFamily",
        "orchestration.getThreadLinkMetadata",
        "orchestration.getThreadProjection",
        "orchestration.getThreadTitles",
        "orchestration.getTurnDiff",
        "orchestration.getTurnItem",
        "orchestration.getWorktreeThreadIds",
        "orchestration.launchThread",
        "orchestration.searchThread",
        "orchestration.searchThreads",
        "orchestration.subscribeCommandOutput",
        "orchestration.subscribeShell",
        "orchestration.subscribeThread",
        "peerLinks.answerRequest",
        "peerLinks.link",
        "peerLinks.list",
        "peerLinks.names",
        "peerLinks.pairClient",
        "peerLinks.pairLink",
        "peerLinks.subscribeThread",
        "peerLinks.threadHistoryPage",
        "peerLinks.threadItem",
        "peerLinks.unlink",
        "preview.adjust",
        "preview.clearProfile",
        "preview.close",
        "preview.list",
        "preview.open",
        "preview.reportProfiles",
        "preview.reportStatus",
        "preview.resize",
        "preview.stopLocalServer",
        "projectClone.cancel",
        "projectClone.retry",
        "projectClone.start",
        "projects.createFromThread",
        "projects.createNew",
        "projects.ensureScratch",
        "projects.listEntries",
        "projects.listIgnoredFiles",
        "projects.mutate",
        "projects.readFile",
        "projects.searchContents",
        "projects.searchEntries",
        "projects.writeFile",
        "provider.auth.cancel",
        "provider.auth.complete",
        "provider.auth.logout",
        "provider.auth.removeMethod",
        "provider.auth.respond",
        "provider.auth.start",
        "provider.auth.subscribe",
        "provider.chatgpt.handoff.subscribe",
        "provider.chatgpt.import-profile",
        "provider.chatgpt.reconnect-profile",
        "provider.consumeResetCredit",
        "provider.install.cancel",
        "provider.install.remove",
        "provider.install.start",
        "provider.install.subscribe",
        "provider.mcpSignIn.complete",
        "provider.mcpSignIn.start",
        "provider.uploadFeedback",
        "pullRequests.activity",
        "pullRequests.changeBreakdown",
        "pullRequests.checks",
        "pullRequests.comment",
        "pullRequests.detail",
        "pullRequests.diffFileContents",
        "pullRequests.filesViewed",
        "pullRequests.filterOptions",
        "pullRequests.generateReviewGuide",
        "pullRequests.invalidate",
        "pullRequests.labelCandidates",
        "pullRequests.linkedThreads",
        "pullRequests.list",
        "pullRequests.listStats",
        "pullRequests.preview",
        "pullRequests.replyToThread",
        "pullRequests.reportState",
        "pullRequests.requestReviewers",
        "pullRequests.reviewGuide",
        "pullRequests.reviewerCandidates",
        "pullRequests.routing",
        "pullRequests.routingIdentity",
        "pullRequests.runAction",
        "pullRequests.setFilesViewed",
        "pullRequests.setLabels",
        "pullRequests.setReaction",
        "pullRequests.setThreadResolution",
        "pullRequests.stack",
        "pullRequests.submitReview",
        "pullRequests.subscribeLinkedThreadRefreshes",
        "pullRequests.subscribeRefreshes",
        "pullRequests.summary",
        "pullRequests.threadComments",
        "pullRequests.update",
        "pullRequests.updateComment",
        "review.getBranchCommits",
        "review.getDiffFileContents",
        "review.getDiffPreview",
        "scheduledTasks.delete",
        "scheduledTasks.getWebhookDelivery",
        "scheduledTasks.listWebhookDeliveries",
        "scheduledTasks.rotateWebhookToken",
        "scheduledTasks.runNow",
        "scheduledTasks.setEnabled",
        "scheduledTasks.subscribe",
        "scheduledTasks.upsert",
        "secrets.answerRequest",
        "server.acceptAcpRegistryUrlAuth",
        "server.checkOtlpEndpoint",
        "server.commitDesktopUpdate",
        "server.deleteAcpRegistrySession",
        "server.disableAcpRegistryProvider",
        "server.getConfig",
        "server.getDatabaseStorage",
        "server.getHostResources",
        "server.getProcessDiagnostics",
        "server.getProcessResourceHistory",
        "server.getProviderRuntimeModeLimits",
        "server.getResourceTelemetryHistory",
        "server.getSettings",
        "server.getStorageCleanupReport",
        "server.getTraceDiagnostics",
        "server.getUsageSummary",
        "server.importAcpRegistrySession",
        "server.listAcpRegistryProviders",
        "server.listAcpRegistrySessions",
        "server.listTextGeneratorModels",
        "server.logoutAcpRegistry",
        "server.prepareAcpRegistryAgent",
        "server.probe",
        "server.reclaimDatabaseSpace",
        "server.refreshProviders",
        "server.removeKeybinding",
        "server.reportClientActivity",
        "server.runStorageCleanup",
        "server.searchAcpRegistry",
        "server.setAcpRegistryProvider",
        "server.uninstallAcpRegistryManagedBinary",
        "server.updateProvider",
        "server.updateServer",
        "server.updateServerWithProgress",
        "server.updateSettings",
        "server.upsertKeybinding",
        "shell.openInEditor",
        "sourceControl.appAccess",
        "sourceControl.cloneRepository",
        "sourceControl.lookupRepository",
        "sourceControl.publishRepository",
        "sourceControl.signInCancel",
        "sourceControl.signInStart",
        "sourceControl.signInWait",
        "sourceControl.star",
        "sourceControl.starred",
        "subscribeAuthAccess",
        "subscribeDeviceState",
        "subscribeDiscoveredLocalServers",
        "subscribeHtmlPreviewTheme",
        "subscribePreviewEvents",
        "subscribeProjectClones",
        "subscribeResourceTelemetry",
        "subscribeServerConfig",
        "subscribeServerLifecycle",
        "subscribeTerminalMetadata",
        "subscribeVcsBranch",
        "subscribeVcsStatus",
        "subscribeWorktreeSetup",
        "terminal.attach",
        "terminal.clear",
        "terminal.close",
        "terminal.observe",
        "terminal.open",
        "terminal.resize",
        "terminal.write",
        "threadHandoff.adopt",
        "threadHandoff.cancel",
        "threadHandoff.options",
        "threadHandoff.start",
        "threads.moveWorkspace",
        "tools.agentMcpServers",
        "tools.list",
        "vcs.createRef",
        "vcs.createWorktree",
        "vcs.init",
        "vcs.listRefs",
        "vcs.pull",
        "vcs.refreshBranch",
        "vcs.refreshStatus",
        "vcs.removeWorktree",
        "vcs.switchRef",
        "workflows.about",
        "workflows.answer",
        "workflows.cancel",
        "workflows.counts",
        "workflows.deleteDefinition",
        "workflows.get",
        "workflows.getDefinition",
        "workflows.resume",
        "workflows.saveDefinition",
        "workflows.subscribe",
        "workspace.addTaskFolderRepository",
        "workspace.approveLayoutCommands",
        "workspace.layoutCommands",
        "workspace.listFolders",
        "workspace.scanFolders",
        "workspace.taskFolder",
        "worktreeSetup.cancel",
    ];

    #[tokio::test]
    async fn the_probe_answers_with_an_iso_server_time() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let value = unary(&router, "server.probe")(request_context(json!({})))
            .await
            .expect("probe");
        let text = value["serverTime"].as_str().expect("server time");
        let parsed = DateTimeUtc::parse(text).expect("iso server time");
        assert!(
            parsed.epoch_millis() > 1_700_000_000_000,
            "case server time is a real instant, got {text}"
        );
        assert_eq!(
            router.methods(),
            EXPECTED_RPC_METHODS,
            "case the registered tags"
        );
    }

    #[tokio::test]
    async fn the_config_stream_opens_with_a_snapshot_and_stays_pending() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let mut events = stream(&router, "subscribeServerConfig", json!({}));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("first event arrives")
            .expect("first event")
            .expect("first event is a value");
        let config = serde_json::to_value(&ctx.config).expect("encode config");
        assert_eq!(
            first,
            json!({ "version": 1, "type": "snapshot", "config": config }),
            "case subscribeServerConfig snapshot event"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), events.next())
                .await
                .is_err(),
            "case the stream stays pending after the snapshot"
        );
    }

    /// Every payload the TS schemas of the three served methods accept.
    fn accepted_payloads() -> Vec<(&'static str, Value)> {
        vec![
            ("server.getConfig", json!({})),
            ("server.getConfig", json!({ "a": 1 })),
            ("server.getConfig", json!([])),
            ("server.getSettings", json!({})),
            ("server.updateSettings", json!({ "patch": {} })),
            ("server.refreshProviders", json!({})),
            ("server.updateProvider", json!({ "provider": "codex" })),
            (
                "server.upsertKeybinding",
                json!({ "key": "ctrl+k", "command": "thread.new" }),
            ),
            (
                "server.removeKeybinding",
                json!({ "key": "ctrl+k", "command": "thread.new" }),
            ),
            ("server.getHostResources", json!({})),
            (
                "server.listTextGeneratorModels",
                json!({ "id": "devReplay" }),
            ),
            ("server.probe", json!({})),
            ("server.probe", json!({ "a": 1 })),
            ("server.probe", json!([])),
            ("subscribeServerConfig", json!({})),
            (
                "subscribeServerConfig",
                json!({ "omitKeybindings": true, "hostPressure": null }),
            ),
            ("subscribeServerConfig", json!({ "unknownKey": 3 })),
            (
                "orchestration.getThreadProjection",
                json!({ "threadId": "thread-a" }),
            ),
            (
                "orchestration.getThreadTitles",
                json!({ "threadIds": ["thread-a"] }),
            ),
            ("orchestration.getThreadTitles", json!({ "threadIds": [] })),
            (
                "orchestration.dispatchCommand",
                dispatch_command_payload("command-a", "thread-a"),
            ),
            (
                "projects.mutate",
                json!({
                    "type": "project.create",
                    "commandId": "command-p",
                    "projectId": "project-p",
                    "title": "Project",
                    "workspaceRoot": "/tmp/project-p",
                }),
            ),
        ]
    }

    /// A `thread.metadata.update` command, the dispatch payload the contract union accepts.
    fn dispatch_command_payload(command_id: &str, thread_id: &str) -> Value {
        json!({
            "type": "thread.metadata.update",
            "commandId": command_id,
            "threadId": thread_id,
            "title": "Renamed",
        })
    }

    /// Every payload the TS schemas of the three served methods reject.
    fn rejected_payloads() -> Vec<(&'static str, Value)> {
        vec![
            ("server.getConfig", Value::Null),
            ("server.getConfig", json!("text")),
            ("server.getConfig", json!(1)),
            ("server.probe", Value::Null),
            ("server.probe", json!("text")),
            ("server.probe", json!(1)),
            ("subscribeServerConfig", Value::Null),
            ("subscribeServerConfig", json!({ "omitKeybindings": "bad" })),
            ("subscribeServerConfig", json!({ "hostPressure": 1 })),
            (
                "subscribeServerConfig",
                json!({ "modelCapabilityProfiles": "yes" }),
            ),
            ("orchestration.getThreadProjection", json!({})),
            (
                "orchestration.getThreadProjection",
                json!({ "threadId": "" }),
            ),
            (
                "orchestration.getThreadProjection",
                json!({ "threadId": 1 }),
            ),
            ("orchestration.getThreadTitles", json!({})),
            (
                "orchestration.getThreadTitles",
                json!({ "threadIds": "thread-a" }),
            ),
            (
                "orchestration.getThreadTitles",
                json!({ "threadIds": [""] }),
            ),
            (
                "orchestration.dispatchCommand",
                json!({ "type": "thread.metadata.update", "threadId": "thread-a" }),
            ),
            (
                "orchestration.dispatchCommand",
                json!({ "type": "unknown.command", "commandId": "command-a" }),
            ),
            (
                "projects.mutate",
                json!({
                    "type": "project.create",
                    "commandId": "command-p",
                    "projectId": "project-p",
                }),
            ),
            (
                "projects.mutate",
                json!({ "type": "project.unknown", "commandId": "command-p" }),
            ),
        ]
    }

    #[tokio::test]
    async fn every_rpc_payload_is_validated_against_its_schema() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let mut checked = 0;
        for (method, payload) in accepted_payloads() {
            assert!(
                router.validate(method, &payload).is_ok(),
                "case {method} accepts {payload}"
            );
            checked += 1;
        }
        for (method, payload) in rejected_payloads() {
            let reason = router
                .validate(method, &payload)
                .expect_err(&format!("case {method} rejects {payload}"));
            assert!(
                reason.contains(method),
                "case {method} names the method, got {reason}"
            );
            checked += 1;
        }
        assert!(checked >= 32, "case {checked} payloads were checked");
    }

    #[tokio::test]
    async fn an_invalid_payload_is_answered_before_the_handler_runs() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let failure = unary(&router, "server.probe")(request_context(json!("nope")))
            .await
            .expect_err("a string payload does not decode");
        match failure {
            RpcFailure::Die(cause) => {
                assert!(
                    cause.to_string().contains("server.probe"),
                    "case the die cause names the method, got {cause}"
                );
            }
            RpcFailure::Fail(cause) => panic!("case the transport fails closed, got {cause:?}"),
        }
    }

    #[test]
    fn the_server_version_is_the_typescript_package_version() {
        let package_json = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../apps/server/package.json");
        let raw = std::fs::read_to_string(&package_json).expect("the TS server package.json");
        let expected = raw
            .parse::<Value>()
            .expect("parse package.json")
            .get("version")
            .and_then(Value::as_str)
            .expect("the version string")
            .to_owned();
        assert_eq!(
            env!("T3_SERVER_VERSION"),
            expected,
            "case the build version"
        );
        assert_ne!(expected, "0.0.0", "case the real server version");

        let dir = tempfile::tempdir().expect("tempdir");
        let config = build_server_config(&config_inputs(dir.path())).expect("server config");
        assert_eq!(
            config.environment.server_version.as_str(),
            expected,
            "case the built server version"
        );
    }
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    /// Golden fixtures live in `rust/golden`, relative to this crate.
    fn golden_path(relative: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden")
            .join(relative)
    }

    fn fixture() -> Value {
        let path = golden_path("orchestration/shell_projection.json");
        let raw = std::fs::read_to_string(&path).expect("read shell fixture");
        serde_json::from_str(&raw).expect("parse shell fixture")
    }

    fn context_with_shell_database() -> (tempfile::TempDir, Arc<ServerContext>) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::copy(
            golden_path("orchestration/shell_reference.sqlite"),
            dir.path().join("statev2.sqlite"),
        )
        .expect("copy golden shell database");
        let pool = Arc::new(
            SqlitePool::open(dir.path().join("statev2.sqlite"), 2).expect("open golden pool"),
        );
        let config = build_server_config(&ConfigInputs {
            environment_id: EnvironmentId::decode("env-1").expect("environment id"),
            host: "127.0.0.1".to_owned(),
            desktop: true,
            cwd: "/tmp/t3".to_owned(),
            keybindings_config_path: dir.path().join("keybindings.json"),
            logs_dir: dir.path().join("logs"),
            database_migration: Some(131),
        })
        .expect("server config");
        let ctx = Arc::new(ServerContext {
            pool,
            config,
            paths: crate::bootstrap::derive_server_paths(dir.path()),
            desktop_readiness_secret: Some("secret".to_owned()),
            shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
            terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
            effects_available: Arc::new(tokio::sync::Notify::new()),
            asset_signing_key: Arc::new(std::sync::OnceLock::new()),
            web_dist: None,
            preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
            device_state: Arc::new(crate::handlers_device::DeviceState::default()),
            guest_signing_key: Arc::new(std::sync::OnceLock::new()),
            peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
        });
        (dir, ctx)
    }

    fn request_context(payload: Value) -> t3_rpc::server::RpcRequestContext {
        t3_rpc::server::RpcRequestContext {
            session: Arc::new(t3_rpc::auth::AuthSession {
                session_id: "session-1".to_owned(),
                subject: "desktop-bootstrap".to_owned(),
                scopes: Vec::new(),
                expires_at_ms: 0,
            }),
            payload,
            headers: Vec::new(),
        }
    }

    #[tokio::test]
    async fn the_archived_shell_snapshot_rpc_reads_the_projection() {
        let fixture = fixture();
        let (_dir, ctx) = context_with_shell_database();
        let router = rpc_router(&ctx);
        let handler = match router
            .get(ORCHESTRATION_GET_ARCHIVED_SHELL_SNAPSHOT)
            .expect("handler")
        {
            t3_rpc::server::RpcHandler::Unary(handler) => Arc::clone(handler),
            t3_rpc::server::RpcHandler::Stream(_) => panic!("case the snapshot RPC is unary"),
        };
        let value = handler(request_context(json!({})))
            .await
            .expect("archived snapshot");
        assert_eq!(
            value, fixture["rpc"]["getArchivedShellSnapshot"],
            "case rpc.getArchivedShellSnapshot"
        );
    }

    #[tokio::test]
    async fn the_shell_stream_starts_with_a_snapshot() {
        let fixture = fixture();
        let (_dir, ctx) = context_with_shell_database();
        let router = rpc_router(&ctx);
        let handler = match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler,
            t3_rpc::server::RpcHandler::Unary(_) => panic!("case subscribeShell is a stream"),
        };
        let mut events = handler(request_context(json!({ "requestCompletionMarker": true })));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("first event arrives")
            .expect("first event")
            .expect("first event is a value");
        assert_eq!(
            first, fixture["rpc"]["subscribeShellFirst"],
            "case rpc.subscribeShellFirst"
        );
        let second = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("marker arrives")
            .expect("marker")
            .expect("marker is a value");
        assert_eq!(
            second,
            json!({ "kind": "synchronized" }),
            "case the marker event"
        );
    }

    #[tokio::test]
    async fn a_fallback_resume_answers_snapshot_required_and_ends() {
        let (_dir, ctx) = context_with_shell_database();
        let head = ctx
            .pool
            .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
            .await
            .expect("head");
        let router = rpc_router(&ctx);
        let handler = match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler,
            t3_rpc::server::RpcHandler::Unary(_) => panic!("case subscribeShell is a stream"),
        };
        let mut events = handler(request_context(json!({
            "afterSequence": head - 1,
            "httpSnapshotFallback": true,
            "requestCompletionMarker": true,
        })));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("first event arrives")
            .expect("first event")
            .expect("first event is a value");
        assert_eq!(
            first,
            json!({ "kind": "snapshot-required" }),
            "case an unplayable cursor asks for the HTTP snapshot"
        );
        assert!(
            events.next().await.is_none(),
            "case the snapshot-required answer ends the stream"
        );
    }

    #[tokio::test]
    async fn a_resume_at_the_head_answers_only_the_marker_and_stays_open() {
        let (_dir, ctx) = context_with_shell_database();
        let head = ctx
            .pool
            .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
            .await
            .expect("head");
        assert!(head > 0, "case the golden database carries events");
        let router = rpc_router(&ctx);
        let handler = match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler,
            t3_rpc::server::RpcHandler::Unary(_) => panic!("case subscribeShell is a stream"),
        };
        let mut events = handler(request_context(json!({
            "afterSequence": head,
            "requestCompletionMarker": true,
        })));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("marker arrives")
            .expect("marker")
            .expect("marker is a value");
        assert_eq!(
            first,
            json!({ "kind": "synchronized" }),
            "case a cursor at the head sends no snapshot"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), events.next())
                .await
                .is_err(),
            "case the resumed stream stays pending"
        );
    }

    #[tokio::test]
    async fn a_stale_cursor_without_fallback_answers_the_snapshot_and_the_marker() {
        let (_dir, ctx) = context_with_shell_database();
        let head = ctx
            .pool
            .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
            .await
            .expect("head");
        let router = rpc_router(&ctx);
        let handler = match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler,
            t3_rpc::server::RpcHandler::Unary(_) => panic!("case subscribeShell is a stream"),
        };
        let mut events = handler(request_context(json!({
            "afterSequence": head - 1,
            "requestCompletionMarker": true,
        })));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("first event arrives")
            .expect("first event")
            .expect("first event is a value");
        assert_eq!(
            first["kind"],
            json!("snapshot"),
            "case the stale cursor gets a snapshot, got {}",
            first["kind"]
        );
        let second = tokio::time::timeout(std::time::Duration::from_secs(10), events.next())
            .await
            .expect("marker arrives")
            .expect("marker")
            .expect("marker is a value");
        assert_eq!(
            second,
            json!({ "kind": "synchronized" }),
            "case the marker follows the snapshot"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), events.next())
                .await
                .is_err(),
            "case the stream stays pending"
        );
    }

    #[tokio::test]
    async fn subscribe_shell_payloads_are_validated_against_their_schema() {
        let (_dir, ctx) = context_with_shell_database();
        let router = rpc_router(&ctx);
        let accepted: Vec<Value> = vec![
            json!({}),
            json!({ "httpSnapshotFallback": true, "afterSequence": 0 }),
            json!({ "knownProjectIdentities": "abc", "omitIdleSubagents": false }),
            json!({ "omitOlderSettled": true, "requestCompletionMarker": true }),
        ];
        let rejected: Vec<Value> = vec![
            json!({ "afterSequence": -1 }),
            json!({ "afterSequence": 1.5 }),
            json!({ "httpSnapshotFallback": false }),
            json!({ "afterSequence": null }),
            json!({ "omitIdleSubagents": null }),
            json!({ "knownProjectIdentities": null }),
        ];
        let mut checked = 0;
        for payload in accepted {
            assert!(
                router
                    .validate(ORCHESTRATION_SUBSCRIBE_SHELL, &payload)
                    .is_ok(),
                "case {payload} is accepted"
            );
            checked += 1;
        }
        for payload in rejected {
            assert!(
                router
                    .validate(ORCHESTRATION_SUBSCRIBE_SHELL, &payload)
                    .is_err(),
                "case {payload} is rejected"
            );
            checked += 1;
        }
        assert_eq!(checked, 10, "case every payload shape was checked");
    }

    #[tokio::test]
    async fn a_non_object_payload_is_rejected() {
        let (_dir, ctx) = context_with_shell_database();
        let router = rpc_router(&ctx);
        let handler = match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler,
            t3_rpc::server::RpcHandler::Unary(_) => panic!("case subscribeShell is a stream"),
        };
        let mut events = handler(request_context(json!({ "afterSequence": "not-a-cursor" })));
        let first = events
            .next()
            .await
            .expect("an event")
            .expect_err("the payload is rejected");
        match first {
            RpcFailure::Die(cause) => assert!(
                cause
                    .as_str()
                    .is_some_and(|reason| reason.contains("Invalid payload")),
                "case the reason names the bad payload: {cause}"
            ),
            RpcFailure::Fail(cause) => {
                panic!("case the transport rejects the payload with a failure: {cause}")
            }
        }
    }
}

#[cfg(test)]
mod dispatch_tests {
    // reason: these tests drive one lane's RPC handlers against the database they set up.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    /// Golden fixtures live in `rust/golden`, relative to this crate.
    fn golden_path(relative: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../golden")
            .join(relative)
    }

    /// A migrated database: seeded from `source` when the case needs the reference shell database.
    fn context_from(source: Option<&std::path::Path>) -> (tempfile::TempDir, Arc<ServerContext>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("statev2.sqlite");
        if let Some(source) = source {
            std::fs::copy(source, &path).expect("copy the reference database");
        }
        let mut conn = rusqlite::Connection::open(&path).expect("open the database");
        t3_sqlite::migrations::run_all(&mut conn).expect("migrate the database");
        drop(conn);
        let pool = Arc::new(SqlitePool::open(&path, 2).expect("open pool"));
        let config = build_server_config(&ConfigInputs {
            environment_id: EnvironmentId::decode("env-1").expect("environment id"),
            host: "127.0.0.1".to_owned(),
            desktop: true,
            cwd: "/tmp/t3".to_owned(),
            keybindings_config_path: dir.path().join("keybindings.json"),
            logs_dir: dir.path().join("logs"),
            database_migration: Some(131),
        })
        .expect("server config");
        let ctx = Arc::new(ServerContext {
            pool,
            config,
            paths: crate::bootstrap::derive_server_paths(dir.path()),
            desktop_readiness_secret: Some("secret".to_owned()),
            shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
            terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
            effects_available: Arc::new(tokio::sync::Notify::new()),
            asset_signing_key: Arc::new(std::sync::OnceLock::new()),
            web_dist: None,
            preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
            device_state: Arc::new(crate::handlers_device::DeviceState::default()),
            guest_signing_key: Arc::new(std::sync::OnceLock::new()),
            peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
        });
        (dir, ctx)
    }

    /// The reference shell database, copied into its own temp directory.
    fn reference() -> std::path::PathBuf {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("statev2.sqlite");
        std::fs::copy(golden_path("orchestration/shell_reference.sqlite"), &path)
            .expect("copy the reference database");
        std::mem::forget(dir);
        path
    }

    fn request_context(payload: Value) -> t3_rpc::server::RpcRequestContext {
        t3_rpc::server::RpcRequestContext {
            session: Arc::new(t3_rpc::auth::AuthSession {
                session_id: "session-1".to_owned(),
                subject: "desktop-bootstrap".to_owned(),
                scopes: Vec::new(),
                expires_at_ms: 0,
            }),
            payload,
            headers: Vec::new(),
        }
    }

    /// Calls one unary RPC by tag.
    async fn call(
        ctx: &Arc<ServerContext>,
        method: &str,
        payload: Value,
    ) -> Result<Value, RpcFailure> {
        let router = rpc_router(ctx);
        let handler = match router.get(method).expect("handler") {
            t3_rpc::server::RpcHandler::Unary(handler) => Arc::clone(handler),
            t3_rpc::server::RpcHandler::Stream(_) => panic!("{method} is not unary"),
        };
        handler(request_context(payload)).await
    }

    /// Opens one `orchestration.subscribeShell` stream.
    fn shell_stream(
        ctx: &Arc<ServerContext>,
        payload: Value,
    ) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Unpin {
        let router = rpc_router(ctx);
        match router.get(ORCHESTRATION_SUBSCRIBE_SHELL).expect("handler") {
            t3_rpc::server::RpcHandler::Stream(handler) => handler(request_context(payload)),
            t3_rpc::server::RpcHandler::Unary(_) => panic!("the shell stream is a stream"),
        }
    }

    /// A `thread.create` command: the fields the reducer reads to open a thread.
    fn create_command(command_id: &str, thread_id: &str, title: &str) -> Value {
        json!({
            "type": "thread.create",
            "createdBy": "user",
            "creationSource": "web",
            "commandId": command_id,
            "threadId": thread_id,
            "projectId": "project-1",
            "title": title,
            "modelSelection": { "instanceId": "instance-1" },
            "runtimeMode": "approval-required",
            "interactionMode": "default",
            "branch": null,
            "worktreePath": null,
        })
    }

    /// A `thread.metadata.update` command carrying a new title.
    fn rename_command(command_id: &str, thread_id: &str, title: &str) -> Value {
        json!({
            "type": "thread.metadata.update",
            "commandId": command_id,
            "threadId": thread_id,
            "title": title,
        })
    }

    fn archive_command(command_id: &str, thread_id: &str) -> Value {
        json!({
            "type": "thread.archive",
            "commandId": command_id,
            "threadId": thread_id,
        })
    }

    /// The stored event count, the number a replay must not change.
    async fn event_count(ctx: &Arc<ServerContext>) -> i64 {
        ctx.pool
            .read(|conn| {
                let count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM orchestration_events", [], |row| {
                        row.get(0)
                    })?;
                Ok(count)
            })
            .await
            .expect("count events")
    }

    #[tokio::test]
    async fn a_dispatched_create_then_rename_advances_the_projection() {
        let (_dir, ctx) = context_from(None);
        let created = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            create_command("command-1", "thread-1", "First"),
        )
        .await
        .expect("the create command commits");
        let first = created["sequence"].as_i64().expect("the create sequence");
        assert!(first > 0, "case the create sequence, got {created}");
        let renamed = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            rename_command("command-2", "thread-1", "Renamed"),
        )
        .await
        .expect("the rename command commits");
        let second = renamed["sequence"].as_i64().expect("the rename sequence");
        assert!(
            second > first,
            "case the rename advances, got {first} then {second}"
        );
        let projection = call(
            &ctx,
            ORCHESTRATION_GET_THREAD_PROJECTION,
            json!({ "threadId": "thread-1" }),
        )
        .await
        .expect("the projection");
        assert_eq!(
            projection["thread"]["title"], "Renamed",
            "case the projection holds the new title: {projection}"
        );
        assert_eq!(
            projection["thread"]["projectId"], "project-1",
            "case the projection holds the project: {projection}"
        );
        for key in t3_sqlite::queries::thread_detail::PROJECTION_KEYS {
            assert!(
                projection.get(*key).is_some(),
                "case the projection carries {key}: {}",
                projection.as_object().expect("object").keys().count()
            );
        }
        // The replayed command id answers with its own sequence and stores nothing new.
        let before = event_count(&ctx).await;
        let replayed = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            create_command("command-1", "thread-1", "First"),
        )
        .await
        .expect("the replayed create answers");
        assert_eq!(
            replayed["sequence"], created["sequence"],
            "case the replay answers the stored sequence: {replayed}"
        );
        assert_eq!(
            event_count(&ctx).await,
            before,
            "case the replay stores no new events"
        );
    }

    #[tokio::test]
    async fn a_missing_thread_projection_answers_the_typed_error() {
        let (_dir, ctx) = context_from(None);
        let failure = call(
            &ctx,
            ORCHESTRATION_GET_THREAD_PROJECTION,
            json!({ "threadId": "thread-absent" }),
        )
        .await
        .expect_err("the missing thread fails");
        let RpcFailure::Fail(value) = failure else {
            panic!("case a failure is a Fail, got {failure:?}");
        };
        assert_eq!(
            value["_tag"], "OrchestrationV2GetThreadProjectionError",
            "case the projection error tag: {value}"
        );
        assert_eq!(
            value["threadId"], "thread-absent",
            "case the projection error names the thread: {value}"
        );
    }

    #[tokio::test]
    async fn thread_titles_answer_only_the_threads_that_exist() {
        let path = reference();
        let (_dir, ctx) = context_from(Some(&path));
        let titles = call(
            &ctx,
            ORCHESTRATION_GET_THREAD_TITLES,
            json!({ "threadIds": ["thread-idle", "thread-absent"] }),
        )
        .await
        .expect("the titles");
        let titles = titles.as_object().expect("the titles object");
        assert_eq!(
            titles.len(),
            1,
            "case only the existing thread is answered: {titles:?}"
        );
        let title = titles["thread-idle"].as_str().expect("a title");
        assert!(
            !title.trim().is_empty(),
            "case the title is not blank: {title:?}"
        );
        let empty = call(
            &ctx,
            ORCHESTRATION_GET_THREAD_TITLES,
            json!({ "threadIds": [] }),
        )
        .await
        .expect("an empty request");
        assert_eq!(
            empty.as_object().expect("object").len(),
            0,
            "case no threads are answered: {empty}"
        );
    }

    #[tokio::test]
    async fn an_open_shell_stream_receives_the_dispatched_delta() {
        let path = reference();
        let (_dir, ctx) = context_from(Some(&path));
        let mut stream = shell_stream(&ctx, json!({}));
        let snapshot = stream
            .next()
            .await
            .expect("the snapshot")
            .expect("the snapshot is no failure");
        assert_eq!(
            snapshot["kind"], "snapshot",
            "case the stream opens: {snapshot}"
        );
        let head = ctx
            .pool
            .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
            .await
            .expect("the head");
        let archived = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            archive_command("command-archive", "thread-idle"),
        )
        .await
        .expect("the archive commits");
        let item = stream
            .next()
            .await
            .expect("the delta")
            .expect("the delta is no failure");
        assert_eq!(
            item["kind"], "thread.removed",
            "case archiving removes the shell: {item}"
        );
        assert_eq!(
            item["threadId"], "thread-idle",
            "case the delta names the thread: {item}"
        );
        assert_eq!(
            item["sequence"].as_i64(),
            archived["sequence"].as_i64(),
            "case the delta carries the dispatch's sequence: {item}"
        );
        assert!(
            item["sequence"].as_i64().expect("sequence") >= head,
            "case the delta is at or past the head: {item}"
        );
        // The renamed thread arrives as an updated shell of the active list.
        let renamed = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            rename_command("command-rename", "thread-done", "Done renamed"),
        )
        .await
        .expect("the rename commits");
        let item = stream
            .next()
            .await
            .expect("the delta")
            .expect("the delta is no failure");
        assert_eq!(
            item["kind"], "thread.updated",
            "case renaming updates: {item}"
        );
        assert_eq!(
            item["thread"]["id"], "thread-done",
            "case the delta carries the shell: {item}"
        );
        assert_eq!(
            item["thread"]["title"], "Done renamed",
            "case the delta carries the new title: {item}"
        );
        assert_eq!(
            item["sequence"].as_i64(),
            renamed["sequence"].as_i64(),
            "case the delta carries the dispatch's sequence: {item}"
        );
        assert!(
            item.get("acknowledgesCommand").is_none(),
            "case the TS-internal acknowledgement marker stays off the wire: {item}"
        );
    }

    #[tokio::test]
    async fn a_resume_inside_the_replay_window_replays_the_missed_delta() {
        let path = reference();
        let (_dir, ctx) = context_from(Some(&path));
        let head = ctx
            .pool
            .read(|conn| t3_sqlite::queries::shell::latest_application_sequence(conn))
            .await
            .expect("the head");
        // A stream opened before the dispatch subscribes to the bus.
        let mut live = shell_stream(&ctx, json!({ "requestCompletionMarker": false }));
        let _ = live.next().await.expect("the snapshot");
        let archived = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            archive_command("command-archive", "thread-idle"),
        )
        .await
        .expect("the archive commits");
        let sequence = archived["sequence"].as_i64().expect("the sequence");
        assert!(
            sequence > head,
            "case the dispatch advanced the head: {archived}"
        );
        // One below the head is inside the buffer, so the missed delta is replayed and the marker
        // follows it; a stream that resumed inside the window never sees a snapshot.
        let mut resumed = shell_stream(
            &ctx,
            json!({
                "afterSequence": sequence - 1,
                "requestCompletionMarker": true,
                "httpSnapshotFallback": true,
            }),
        );
        let first = resumed
            .next()
            .await
            .expect("the replay")
            .expect("the replay is no failure");
        assert_eq!(
            first["kind"], "thread.removed",
            "case the replay holds the missed delta: {first}"
        );
        assert_eq!(
            first["sequence"], sequence,
            "case the replay carries the sequence: {first}"
        );
        let marker = resumed
            .next()
            .await
            .expect("the marker")
            .expect("the marker is no failure");
        assert_eq!(
            marker["kind"], "synchronized",
            "case the marker follows the replay: {marker}"
        );
        drop(resumed);
        drop(live);
    }

    #[tokio::test]
    async fn a_resume_from_behind_the_buffer_answers_snapshot_required() {
        let path = reference();
        let (_dir, ctx) = context_from(Some(&path));
        // More deltas than the buffer holds: the buffer drops its oldest and its floor rises, so a
        // cursor from before that floor can only be caught up by a snapshot.
        let capacity = i64::try_from(crate::shell_bus::REPLAY_CAPACITY).expect("the capacity");
        let items: Vec<Value> = (1..=capacity + 1)
            .map(|sequence| json!({ "kind": "thread.updated", "sequence": sequence }))
            .collect();
        // One open stream listens, so the bus has someone to send to and buffers the deltas.
        let mut listener = shell_stream(&ctx, json!({}));
        let snapshot = listener
            .next()
            .await
            .expect("the snapshot")
            .expect("the snapshot is no failure");
        assert_eq!(
            snapshot["kind"], "snapshot",
            "case the listener opens: {snapshot}"
        );
        let published = ctx.shell_bus.publish(&items).await;
        assert_eq!(
            published,
            items.len(),
            "case every delta reached the listener"
        );
        let floor = ctx
            .shell_bus
            .floor_sequence()
            .await
            .expect("the buffer's floor");
        assert!(
            floor > 1,
            "case the buffer dropped its oldest delta, got floor {floor}"
        );
        let stream = shell_stream(
            &ctx,
            json!({
                // The cursor never saw the dropped delta (`floor - 1`), so it is behind the buffer.
                "afterSequence": floor - 2,
                "requestCompletionMarker": true,
                "httpSnapshotFallback": true,
            }),
        );
        let items: Vec<Value> = stream
            .map(|item| item.expect("the item"))
            .collect::<Vec<_>>()
            .await;
        assert_eq!(
            items,
            vec![json!({ "kind": "snapshot-required" })],
            "case a cursor behind the floor ends with snapshot-required: {items:?}"
        );
        drop(listener);
    }

    #[tokio::test]
    async fn an_unsupported_command_commits_nothing() {
        let (_dir, ctx) = context_from(None);
        let mut command = create_command("command-1", "thread-1", "First");
        command["initialMessage"] = json!({ "body": "hello" });
        let failure = call(&ctx, ORCHESTRATION_DISPATCH_COMMAND, command)
            .await
            .expect_err("the unsupported command fails");
        let RpcFailure::Fail(value) = failure else {
            panic!("case a failure is a Fail, got {failure:?}");
        };
        assert_eq!(
            value["_tag"], "OrchestrationV2DispatchCommandError",
            "case ws.ts wraps every dispatch failure: {value}"
        );
        assert_eq!(
            value["cause"]["_tag"], "OrchestratorReducerUnsupportedError",
            "case the cause keeps the reducer's tag: {value}"
        );
        assert_eq!(
            value["commandId"], "command-1",
            "case the error names the command: {value}"
        );
        assert_eq!(
            value["commandType"], "thread.create",
            "case the error names the command type: {value}"
        );
        assert!(
            value["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("initialMessage")),
            "case the error carries the detail: {value}"
        );
        assert_eq!(event_count(&ctx).await, 0, "case nothing committed");
        let receipts = ctx
            .pool
            .read(|conn| {
                let count: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM orchestration_command_receipts",
                    [],
                    |row| row.get(0),
                )?;
                Ok(count)
            })
            .await
            .expect("count receipts");
        assert_eq!(receipts, 0, "case no receipt was stored");
    }

    #[tokio::test]
    async fn a_rejected_command_commits_a_rejected_receipt() {
        let (_dir, ctx) = context_from(None);
        call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            create_command("command-1", "thread-1", "First"),
        )
        .await
        .expect("the create commits");
        let after_create = event_count(&ctx).await;
        let failure = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            create_command("command-2", "thread-1", "Again"),
        )
        .await
        .expect_err("the duplicate thread fails");
        let RpcFailure::Fail(value) = failure else {
            panic!("case a failure is a Fail, got {failure:?}");
        };
        assert_eq!(
            value["commandId"], "command-2",
            "case the rejection names the command: {value}"
        );
        assert!(
            value["message"].as_str().is_some(),
            "case the rejection carries a message: {value}"
        );
        assert_eq!(
            event_count(&ctx).await,
            after_create,
            "case the rejection stored no events"
        );
        let receipt: Option<String> = ctx
            .pool
            .read(|conn| {
                let receipt = conn
                    .query_row(
                        "SELECT status FROM orchestration_command_receipts WHERE command_id = 'command-2'",
                        [],
                        |row| row.get::<_, String>(0),
                    )
                    .ok();
                Ok(receipt)
            })
            .await
            .expect("read the receipt");
        assert_eq!(
            receipt.as_deref(),
            Some("rejected"),
            "case the rejection is receipted: {receipt:?}"
        );
    }

    #[tokio::test]
    async fn a_project_mutation_creates_then_updates_and_the_snapshot_shows_it() {
        let (_dir, ctx) = context_from(None);
        let created = call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.create",
                "commandId": "project-command-1",
                "projectId": "project-1",
                "title": "First title",
                "workspaceRoot": "/tmp/t3/project-1",
            }),
        )
        .await
        .expect("the project is created");
        assert_eq!(
            created["id"], "project-1",
            "case the created project: {created}"
        );
        assert_eq!(
            created["title"], "First title",
            "case the created project's title: {created}"
        );
        assert_eq!(
            created["workspaceRoot"], "/tmp/t3/project-1",
            "case the created project's workspace: {created}"
        );
        assert_eq!(
            created["scripts"],
            json!([]),
            "case an absent scripts list becomes the TS default []: {created}"
        );
        let updated = call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.update",
                "commandId": "project-command-2",
                "projectId": "project-1",
                "title": "Renamed project",
            }),
        )
        .await
        .expect("the project is renamed");
        assert_eq!(
            updated["title"], "Renamed project",
            "case the renamed project: {updated}"
        );
        assert_eq!(
            updated["workspaceRoot"], "/tmp/t3/project-1",
            "case the rename keeps the workspace: {updated}"
        );
        // The shell snapshot's project list is the projection the mutation committed.
        let snapshot = call(&ctx, ORCHESTRATION_GET_ARCHIVED_SHELL_SNAPSHOT, json!({}))
            .await
            .expect("the archived snapshot");
        let projects = snapshot["projects"].as_array().expect("the project list");
        let project = projects
            .iter()
            .find(|project| project["id"] == "project-1")
            .expect("the created project");
        assert_eq!(
            project["title"], "Renamed project",
            "case the snapshot holds the rename: {projects:?}"
        );
        // A rejected mutation answers the typed error and leaves the project as it was.
        let failure = call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.update",
                "commandId": "project-command-3",
                "projectId": "project-absent",
                "title": "Nobody",
            }),
        )
        .await
        .expect_err("the missing project fails");
        let RpcFailure::Fail(value) = failure else {
            panic!("case a failure is a Fail, got {failure:?}");
        };
        assert_eq!(
            value["_tag"], "ProjectMutationError",
            "case the project error tag: {value}"
        );
        assert_eq!(
            value["commandId"], "project-command-3",
            "case the project error names the command: {value}"
        );
    }

    #[tokio::test]
    async fn a_created_thread_deletes_once_the_planner_allocates_ids_per_request() {
        let (_dir, ctx) = context_from(None);
        call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            create_command("command-1", "thread-1", "First"),
        )
        .await
        .expect("the create command commits");
        // `thread.delete` plans one event and four effects, so the planner has to allocate each id
        // the reducer asks for instead of a fixed batch per attempt.
        let deleted = call(
            &ctx,
            ORCHESTRATION_DISPATCH_COMMAND,
            json!({
                "type": "thread.delete",
                "commandId": "command-2",
                "threadId": "thread-1",
            }),
        )
        .await
        .expect("the delete command commits");
        assert!(
            deleted["sequence"]
                .as_i64()
                .is_some_and(|sequence| sequence > 0),
            "case the delete sequence: {deleted}"
        );
        let projection = call(
            &ctx,
            ORCHESTRATION_GET_THREAD_PROJECTION,
            json!({ "threadId": "thread-1" }),
        )
        .await
        .expect("the projection");
        assert!(
            projection["thread"]["deletedAt"].is_string(),
            "case the thread is deleted: {projection}"
        );
    }

    /// Reads the next delta of an open shell stream, failing with `case` when none arrives.
    async fn next_delta(
        stream: &mut (impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Unpin),
        case: &str,
    ) -> Value {
        stream
            .next()
            .await
            .unwrap_or_else(|| panic!("case {case} arrives"))
            .expect("the delta is no failure")
    }

    /// A `project.create` mutation payload.
    fn create_project_payload(
        command_id: &str,
        project_id: &str,
        title: &str,
        root: &str,
    ) -> Value {
        json!({
            "type": "project.create",
            "commandId": command_id,
            "projectId": project_id,
            "title": title,
            "workspaceRoot": root,
        })
    }

    #[tokio::test]
    async fn project_mutations_publish_updated_then_removed_shell_deltas() {
        let (_dir, ctx) = context_from(None);
        let mut stream = shell_stream(&ctx, json!({}));
        let snapshot = stream
            .next()
            .await
            .expect("the snapshot")
            .expect("the snapshot is no failure");
        assert_eq!(
            snapshot["kind"], "snapshot",
            "case the stream opens: {snapshot}"
        );
        let created = call(
            &ctx,
            PROJECTS_MUTATE,
            create_project_payload(
                "project-command-1",
                "project-1",
                "First title",
                "/tmp/t3/project-1",
            ),
        )
        .await
        .expect("the project is created");
        assert_eq!(
            created["id"], "project-1",
            "case the created project: {created}"
        );
        let first = next_delta(&mut stream, "the create delta").await;
        assert_eq!(
            first["kind"], "project.updated",
            "case the create delta updates the shell: {first}"
        );
        assert_eq!(
            first["project"]["id"], "project-1",
            "case the delta carries the shell: {first}"
        );
        assert_eq!(
            first["project"]["title"], "First title",
            "case the shell holds the title: {first}"
        );
        let updated = call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.update",
                "commandId": "project-command-2",
                "projectId": "project-1",
                "title": "Renamed project",
            }),
        )
        .await
        .expect("the rename commits");
        assert_eq!(
            updated["title"], "Renamed project",
            "case the renamed project: {updated}"
        );
        let second = next_delta(&mut stream, "the rename delta").await;
        assert_eq!(
            second["kind"], "project.updated",
            "case the rename delta updates the shell: {second}"
        );
        assert_eq!(
            second["project"]["title"], "Renamed project",
            "case the shell holds the rename: {second}"
        );
        call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.delete",
                "commandId": "project-command-3",
                "projectId": "project-1",
            }),
        )
        .await
        .expect("the delete commits");
        let third = next_delta(&mut stream, "the delete delta").await;
        assert_eq!(
            third["kind"], "project.removed",
            "case the delete delta removes the shell: {third}"
        );
        assert_eq!(
            third["projectId"], "project-1",
            "case the removal names the project: {third}"
        );
        assert!(
            third.get("project").is_none(),
            "case the removal carries no shell: {third}"
        );
        let first_sequence = first["sequence"].as_i64().expect("the first sequence");
        let second_sequence = second["sequence"].as_i64().expect("the second sequence");
        let third_sequence = third["sequence"].as_i64().expect("the third sequence");
        assert!(
            first_sequence < second_sequence && second_sequence < third_sequence,
            "case the committed sequences increase: {first_sequence}, {second_sequence}, {third_sequence}"
        );
    }

    #[test]
    fn the_high_water_follows_the_snapshot_then_the_last_replayed_delta() {
        let snapshot = ShellStreamPlan {
            items: vec![Ok(json!({
                "kind": "snapshot",
                "snapshot": { "snapshotSequence": 7 },
            }))],
            stays_open: true,
        };
        assert_eq!(
            shell_stream_high_water(&snapshot, 0),
            7,
            "case the snapshot's sequence wins"
        );
        let replay = ShellStreamPlan {
            items: vec![
                Ok(json!({ "kind": "thread.updated", "sequence": 9 })),
                Ok(json!({ "kind": "thread.removed", "sequence": 11 })),
            ],
            stays_open: true,
        };
        assert_eq!(
            shell_stream_high_water(&replay, 5),
            11,
            "case the last replayed delta wins"
        );
        let empty = ShellStreamPlan {
            items: Vec::new(),
            stays_open: true,
        };
        assert_eq!(
            shell_stream_high_water(&empty, 6),
            6,
            "case the resume cursor stands in"
        );
    }

    /// The snapshot trim options a lag resnapshot reuses.
    fn subscriber_options() -> ShellSubscriberOptions {
        ShellSubscriberOptions {
            omit_idle_subagents: false,
            omit_older_settled: false,
        }
    }

    #[tokio::test]
    async fn a_live_stream_drops_duplicates_and_recovers_from_lag() {
        let (_dir, ctx) = context_from(None);
        // Deltas at or below the high-water mark duplicate the snapshot and never reach the wire.
        let (buffered, receiver, _coverage) = ctx.shell_bus.subscribe(0).await;
        assert!(buffered.is_empty(), "case a fresh bus buffers nothing");
        let items: Vec<Value> = (1..=3)
            .map(|sequence| json!({ "kind": "thread.updated", "sequence": sequence }))
            .collect();
        assert_eq!(
            ctx.shell_bus.publish(&items).await,
            items.len(),
            "case every delta reached the subscriber"
        );
        let mut live = Box::pin(live_shell_items(LiveShellState {
            receiver,
            high_water: 2,
            snapshot_fallback: false,
            ctx: Arc::clone(&ctx),
            options: subscriber_options(),
            ended: false,
        }));
        let item = live
            .next()
            .await
            .expect("the delta")
            .expect("the delta is no failure");
        assert_eq!(
            item["sequence"],
            json!(3),
            "case only the delta above the high-water mark: {item}"
        );
        drop(live);
        // A subscriber that fell behind its channel either ends with `snapshot-required` or reads a
        // fresh snapshot.
        let capacity = i64::try_from(crate::shell_bus::REPLAY_CAPACITY).expect("the capacity");
        let junk: Vec<Value> = (1..=capacity + 1)
            .map(|sequence| json!({ "kind": "thread.updated", "sequence": sequence }))
            .collect();
        let (buffered, receiver, _coverage) = ctx.shell_bus.subscribe(0).await;
        drop(buffered);
        assert_eq!(
            ctx.shell_bus.publish(&junk).await,
            junk.len(),
            "case the bus still sends to the subscriber"
        );
        let mut fallback = Box::pin(live_shell_items(LiveShellState {
            receiver,
            high_water: 0,
            snapshot_fallback: true,
            ctx: Arc::clone(&ctx),
            options: subscriber_options(),
            ended: false,
        }));
        let item = fallback
            .next()
            .await
            .expect("the answer")
            .expect("the answer is no failure");
        assert_eq!(
            item,
            json!({ "kind": "snapshot-required" }),
            "case the fallback ends the stream: {item}"
        );
        assert!(
            fallback.next().await.is_none(),
            "case the stream ends after the fallback"
        );
        let (buffered, receiver, _coverage) = ctx.shell_bus.subscribe(0).await;
        drop(buffered);
        assert_eq!(
            ctx.shell_bus.publish(&junk).await,
            junk.len(),
            "case the bus still sends to the second subscriber"
        );
        let mut resnapshot = Box::pin(live_shell_items(LiveShellState {
            receiver,
            high_water: 0,
            snapshot_fallback: false,
            ctx: Arc::clone(&ctx),
            options: subscriber_options(),
            ended: false,
        }));
        let item = resnapshot
            .next()
            .await
            .expect("the snapshot")
            .expect("the snapshot is no failure");
        assert_eq!(
            item["kind"], "snapshot",
            "case the lagged subscriber reads a fresh snapshot: {item}"
        );
        drop(resnapshot);
    }

    #[test]
    fn a_null_favicon_path_deserializes_as_an_explicit_clear() {
        let cleared: ProjectUpdatePayload = serde_json::from_value(json!({
            "commandId": "command-1",
            "projectId": "project-1",
            "faviconPath": null,
        }))
        .expect("the payload");
        assert_eq!(
            cleared.favicon_path,
            Some(None),
            "case an explicit null is a present clear"
        );
        let absent: ProjectUpdatePayload = serde_json::from_value(json!({
            "commandId": "command-1",
            "projectId": "project-1",
        }))
        .expect("the payload");
        assert_eq!(absent.favicon_path, None, "case an absent key stays absent");
        let value: ProjectUpdatePayload = serde_json::from_value(json!({
            "commandId": "command-1",
            "projectId": "project-1",
            "faviconPath": "/tmp/favicon.png",
        }))
        .expect("the payload");
        assert_eq!(
            value.favicon_path,
            Some(Some(
                TrimmedNonEmptyString::decode("/tmp/favicon.png").expect("the path")
            )),
            "case the path decodes"
        );
        let command = ProjectMutationPayload::Update(Box::new(value)).command();
        assert_eq!(
            command["faviconPath"],
            json!("/tmp/favicon.png"),
            "case the path travels as text: {command}"
        );
        let command = ProjectMutationPayload::Update(Box::new(cleared)).command();
        assert_eq!(
            command["faviconPath"],
            Value::Null,
            "case the clear travels as an explicit null: {command}"
        );
        let command = ProjectMutationPayload::Update(Box::new(absent)).command();
        assert!(
            command.get("faviconPath").is_none(),
            "case an absent key stays out of the command: {command}"
        );
    }

    #[tokio::test]
    async fn moving_a_project_onto_another_projects_root_is_rejected() {
        let (_dir, ctx) = context_from(None);
        for (command_id, project_id, root) in [
            ("project-command-1", "project-1", "/tmp/ws-one"),
            ("project-command-2", "project-2", "/tmp/ws-two"),
        ] {
            call(
                &ctx,
                PROJECTS_MUTATE,
                json!({
                    "type": "project.create",
                    "commandId": command_id,
                    "projectId": project_id,
                    "title": project_id,
                    "workspaceRoot": root,
                }),
            )
            .await
            .expect("the project is created");
        }
        let failure = call(
            &ctx,
            PROJECTS_MUTATE,
            json!({
                "type": "project.update",
                "commandId": "project-command-3",
                "projectId": "project-2",
                "workspaceRoot": "/tmp/ws-one",
            }),
        )
        .await
        .expect_err("the conflicting move fails");
        let RpcFailure::Fail(value) = failure else {
            panic!("case a failure is a Fail, got {failure:?}");
        };
        assert_eq!(
            value["_tag"], "ProjectMutationError",
            "case the project error tag: {value}"
        );
        assert!(
            value["message"].as_str().is_some_and(|message| {
                message.contains(
                    "Active project 'project-1' already exists for workspace root '/tmp/ws-one'.",
                )
            }),
            "case the conflict names the owner and the root: {value}"
        );
        // The rejected move leaves the project on its own root.
        let snapshot = call(&ctx, ORCHESTRATION_GET_ARCHIVED_SHELL_SNAPSHOT, json!({}))
            .await
            .expect("the archived snapshot");
        let projects = snapshot["projects"].as_array().expect("the project list");
        let project = projects
            .iter()
            .find(|project| project["id"] == "project-2")
            .expect("project-2");
        assert_eq!(
            project["workspaceRoot"], "/tmp/ws-two",
            "case the rejected move changed nothing: {projects:?}"
        );
    }

    #[tokio::test]
    async fn a_replayed_project_mutation_answers_the_project_it_committed() {
        let (_dir, ctx) = context_from(None);
        let payload = json!({
            "type": "project.create",
            "commandId": "project-command-1",
            "projectId": "project-1",
            "title": "First title",
            "workspaceRoot": "/tmp/t3/project-1",
        });
        // An open stream listens for the deltas a replay must not publish again.
        let mut stream = shell_stream(&ctx, json!({}));
        let snapshot = stream
            .next()
            .await
            .expect("the snapshot")
            .expect("the snapshot is no failure");
        assert_eq!(
            snapshot["kind"], "snapshot",
            "case the stream opens: {snapshot}"
        );
        let first = call(&ctx, PROJECTS_MUTATE, payload.clone())
            .await
            .expect("the create commits");
        let delta = stream
            .next()
            .await
            .expect("the delta")
            .expect("the delta is no failure");
        assert_eq!(
            delta["kind"], "project.updated",
            "case the create publishes one delta: {delta}"
        );
        let again = call(&ctx, PROJECTS_MUTATE, payload)
            .await
            .expect("the replayed create answers");
        assert_eq!(
            again, first,
            "case the replay answers the same project: {again} vs {first}"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), stream.next())
                .await
                .is_err(),
            "case the replay publishes no delta"
        );
    }
}
