//! The live RPC handlers of the `t3-server` binary: `server.getConfig`, `server.probe`,
//! `orchestration.getArchivedShellSnapshot` and `orchestration.subscribeShell` (lane F2-01).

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
use t3_contracts::forward_compat::{LiteralTrue, optional_key};
use t3_contracts::js::js_trim;
use t3_contracts::server::{ServerConfig, ServerObservability, default_server_settings};
use t3_contracts::{DateTimeUtc, EnvironmentId};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::error::SqliteError;
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::shell::ShellSubscriberOptions;

use crate::bootstrap::{ServerPaths, hostname_label};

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
    Ok(ServerConfig {
        environment: descriptor,
        auth: auth_descriptor(&inputs.host, inputs.desktop)?,
        cwd: trimmed("the working directory", &inputs.cwd)?,
        hostname: None,
        keybindings_config_path: trimmed(
            "the keybindings config path",
            &inputs.keybindings_config_path.display().to_string(),
        )?,
        keybindings: Vec::new(),
        issues: Vec::new(),
        providers: Vec::new(),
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
    RpcRouter::new()
        .typed_unary(
            "server.getConfig",
            move |_context, _payload: EmptyPayload| {
                let ctx = Arc::clone(&config_context);
                async move {
                    match config_value(&ctx) {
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
async fn shell_stream_plan(
    ctx: &ServerContext,
    after_sequence: Option<NonNegativeInt>,
    http_snapshot_fallback: bool,
    wants_marker: bool,
    options: ShellSubscriberOptions,
) -> Result<ShellStreamPlan, RpcFailure> {
    let marker = || Ok(json!({ "kind": "synchronized" }));
    let with_marker = |item: Value| {
        if wants_marker {
            vec![Ok(item), marker()]
        } else {
            vec![Ok(item)]
        }
    };
    match after_sequence {
        None => {
            let snapshot = subscribe_shell_snapshot(ctx, options).await?;
            Ok(ShellStreamPlan {
                items: with_marker(snapshot),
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
            } else if http_snapshot_fallback {
                // This server replays nothing, so a gap is answered with the HTTP snapshot download
                // and the socket stream ends.
                Ok(ShellStreamPlan {
                    items: vec![Ok(json!({ "kind": "snapshot-required" }))],
                    stays_open: false,
                })
            } else {
                let snapshot = subscribe_shell_snapshot(ctx, options).await?;
                Ok(ShellStreamPlan {
                    items: with_marker(snapshot),
                    stays_open: true,
                })
            }
        }
    }
}

/// The first `orchestration.subscribeShell` item: the active shell snapshot, trimmed as asked.
async fn subscribe_shell_snapshot(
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

/// `subscribeOrchestrationV2Shell`: the snapshot or the resume answer, then a stream that stays
/// open until the client drops it (or ends at once for `snapshot-required`).
fn subscribe_shell(
    ctx: Arc<ServerContext>,
    payload: &SubscribeShellPayload,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send + use<> {
    let after_sequence = payload.after_sequence;
    let http_snapshot_fallback = payload.http_snapshot_fallback.is_some();
    let wants_marker = payload.request_completion_marker == Some(true);
    let options = ShellSubscriberOptions {
        omit_idle_subagents: payload.omit_idle_subagents == Some(true),
        omit_older_settled: payload.omit_older_settled == Some(true),
    };
    futures_util::stream::once(async move {
        shell_stream_plan(
            &ctx,
            after_sequence,
            http_snapshot_fallback,
            wants_marker,
            options,
        )
        .await
    })
    .flat_map(|plan| {
        let stream: futures_util::stream::BoxStream<'static, Result<Value, RpcFailure>> = match plan
        {
            Ok(plan) => {
                let items = futures_util::stream::iter(plan.items);
                if plan.stays_open {
                    Box::pin(items.chain(futures_util::stream::pending()))
                } else {
                    Box::pin(items)
                }
            }
            Err(failure) => Box::pin(futures_util::stream::iter(vec![Err(failure)])),
        };
        stream
    })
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

fn config_value(ctx: &ServerContext) -> Result<Value, ServerError> {
    serde_json::to_value(&ctx.config).map_err(ServerError::from)
}

/// `subscribeServerConfig`: the `snapshot` event, then a stream that stays open (this server has
/// no settings, keybinding or provider changes to publish yet), so dropping it cancels everything.
fn subscribe_server_config(
    ctx: Arc<ServerContext>,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let snapshot = futures_util::stream::once(async move {
        let config = config_value(&ctx).map_err(|error| rpc_defect(&error))?;
        Ok(json!({ "version": 1, "type": "snapshot", "config": config }))
    });
    snapshot.chain(futures_util::stream::pending())
}

/// `serverProbe`: the host clock when the request arrived.
fn probe() -> Result<Value, ServerError> {
    Ok(json!({ "serverTime": now_iso()? }))
}

/// The host clock as an ISO instant (`DateTime.formatIso`).
fn now_iso() -> Result<String, ServerError> {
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

/// An unexpected handler failure: the transport encodes it as a `Die` cause.
fn rpc_defect(error: &ServerError) -> RpcFailure {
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
            vec![
                "orchestration.getArchivedShellSnapshot",
                "orchestration.subscribeShell",
                "server.getConfig",
                "server.probe",
                "subscribeServerConfig",
            ],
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
            ("server.probe", json!({})),
            ("server.probe", json!({ "a": 1 })),
            ("server.probe", json!([])),
            ("subscribeServerConfig", json!({})),
            (
                "subscribeServerConfig",
                json!({ "omitKeybindings": true, "hostPressure": null }),
            ),
            ("subscribeServerConfig", json!({ "unknownKey": 3 })),
        ]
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
        assert!(checked >= 19, "case {checked} payloads were checked");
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
