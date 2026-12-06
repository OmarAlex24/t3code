//! The live RPC handlers of the `t3-server` binary: `server.getConfig`, `server.probe`,
//! `orchestration.getArchivedShellSnapshot` and `orchestration.subscribeShell` (lane F1-09B).

use std::sync::Arc;

use futures_util::StreamExt as _;

use serde_json::{Map, Value, json};
use t3_contracts::auth::{
    ServerAuthBootstrapMethod, ServerAuthDescriptor, ServerAuthPolicy, ServerAuthSessionMethod,
};
use t3_contracts::base::{SafeInt, TrimmedNonEmptyString, WireInt, WireString};
use t3_contracts::environment::{
    ExecutionEnvironmentCapabilities, ExecutionEnvironmentDescriptor, ExecutionEnvironmentPlatform,
    ExecutionEnvironmentPlatformArch, ExecutionEnvironmentPlatformOs,
    ORCHESTRATION_PROTOCOL_VERSION,
};
use t3_contracts::js::js_trim;
use t3_contracts::server::{ServerConfig, ServerObservability, default_server_settings};
use t3_contracts::{DateTimeUtc, EnvironmentId};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::shell::read_shell_snapshot_parts;

use crate::bootstrap::{ServerPaths, hostname_label};

/// The projection schema version the shell snapshot carries.
pub const ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION: i64 = 2;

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
        server_version: trimmed("the server version", env!("CARGO_PKG_VERSION"))?,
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

/// The handlers the RPC transport serves.
#[must_use]
pub fn rpc_router(ctx: &Arc<ServerContext>) -> RpcRouter {
    let config_context = Arc::clone(ctx);
    let snapshot_context = Arc::clone(ctx);
    let shell_context = Arc::clone(ctx);
    RpcRouter::new()
        .unary("server.getConfig", move |_context| {
            let ctx = Arc::clone(&config_context);
            async move {
                serde_json::to_value(&ctx.config)
                    .map_err(ServerError::from)
                    .map_err(|error| rpc_defect(&error))
            }
        })
        .unary("server.probe", |_context| async move {
            probe().map_err(|error| rpc_defect(&error))
        })
        .unary("orchestration.getArchivedShellSnapshot", move |_context| {
            let ctx = Arc::clone(&snapshot_context);
            async move {
                archived_shell_snapshot(&ctx).await.map_err(|_| {
                    get_shell_snapshot_failure("Failed to load archived thread snapshot")
                })
            }
        })
        .stream("orchestration.subscribeShell", move |context| {
            let wants_marker = context.payload.get("requestCompletionMarker") == Some(&json!(true));
            subscribe_shell(Arc::clone(&shell_context), wants_marker)
        })
}

/// `serverProbe`: the host clock when the request arrived.
fn probe() -> Result<Value, ServerError> {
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
    let value = json!({
        "serverTime": DateTimeUtc::from_epoch_millis(millis)
            .map_err(|cause| ServerError::Invalid {
                message: "the host clock".to_owned(),
                cause: Box::new(cause),
            })?
            .to_iso_string(),
    });
    Ok(value)
}

/// An unexpected handler failure: the transport encodes it as a `Die` cause.
fn rpc_defect(error: &ServerError) -> RpcFailure {
    RpcFailure::Die(json!({ "message": error.to_string() }))
}

/// `getOrchestrationV2ArchivedShellSnapshot`: the archived threads and the project shells.
async fn archived_shell_snapshot(ctx: &ServerContext) -> Result<Value, ServerError> {
    let parts = ctx
        .pool
        .read(|conn| read_shell_snapshot_parts(conn))
        .await?;
    let mut snapshot = Map::new();
    snapshot.insert(
        "schemaVersion".to_owned(),
        json!(ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION),
    );
    snapshot.insert(
        "snapshotSequence".to_owned(),
        json!(parts.snapshot_sequence),
    );
    snapshot.insert("projects".to_owned(), json!(parts.projects));
    snapshot.insert("threads".to_owned(), json!(parts.archived_threads));
    Ok(Value::Object(snapshot))
}

fn get_shell_snapshot_failure(message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetShellSnapshotError",
        "message": message,
    }))
}

/// `subscribeOrchestrationV2Shell`: the snapshot item, the optional completion marker, then a
/// stream that stays open so dropping it cancels everything.
fn subscribe_shell(
    ctx: Arc<ServerContext>,
    wants_marker: bool,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send {
    let snapshot = futures_util::stream::once(async move {
        let parts = ctx
            .pool
            .read(|conn| read_shell_snapshot_parts(conn))
            .await
            .map_err(|_| get_shell_snapshot_failure("Failed to load the shell snapshot"))?;
        let mut shell = Map::new();
        shell.insert(
            "schemaVersion".to_owned(),
            json!(ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION),
        );
        shell.insert(
            "snapshotSequence".to_owned(),
            json!(parts.snapshot_sequence),
        );
        shell.insert("threads".to_owned(), json!(parts.threads));
        shell.insert("archivedThreads".to_owned(), json!(parts.archived_threads));
        shell.insert("projects".to_owned(), json!(parts.projects));
        Ok(json!({ "kind": "snapshot", "snapshot": Value::Object(shell) }))
    });
    let marker = futures_util::stream::iter(
        wants_marker
            .then_some(vec![Ok(json!({ "kind": "synchronized" }))])
            .unwrap_or_default(),
    );
    snapshot
        .chain(marker)
        .chain(futures_util::stream::pending())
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

    /// Reads a golden fixture the way `t3_parity_harness` does, without depending on it.
    fn load_golden(relative: &str) -> Value {
        let path = golden_path(relative);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!("read golden {}: {error}", path.display());
        });
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse golden: {error}"))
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
                "server.probe"
            ],
            "case the registered tags"
        );
    }

    /// The golden `shellSnapshot.output` threads are fully assembled shells (runs, item counts,
    /// provider threads joined in), which the F1-08 shell queries do not read yet, so the fixture
    /// is compared on the parts this lane owns: the thread selection, order, sequence and projects.
    fn golden_ids(threads: &Value) -> Vec<String> {
        threads
            .as_array()
            .expect("thread array")
            .iter()
            .map(|thread| thread["id"].as_str().expect("thread id").to_owned())
            .collect()
    }

    #[tokio::test]
    async fn the_archived_snapshot_matches_the_golden_fixture() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let value =
            unary(&router, "orchestration.getArchivedShellSnapshot")(request_context(json!({})))
                .await
                .expect("archived snapshot");
        let golden = load_golden("sqlite/wave1b_queries.json");
        assert_eq!(
            value["schemaVersion"], 2,
            "case wave1b archived snapshot schemaVersion"
        );
        assert_eq!(
            value["snapshotSequence"], golden["shellSnapshot"]["output"]["snapshotSequence"],
            "case wave1b archived snapshot snapshotSequence"
        );
        assert_eq!(
            golden_ids(&value["threads"]),
            golden_ids(&golden["shellSnapshot"]["output"]["archivedThreads"]),
            "case wave1b archived snapshot threads"
        );
        assert_eq!(
            value["projects"], golden["listProjectShells"]["output"],
            "case wave1b archived snapshot projects"
        );
        assert_eq!(
            value
                .as_object()
                .expect("snapshot object")
                .keys()
                .collect::<Vec<_>>(),
            ["schemaVersion", "snapshotSequence", "projects", "threads"],
            "case wave1b archived snapshot key order"
        );
    }

    #[tokio::test]
    async fn the_shell_stream_opens_with_a_snapshot_and_stays_pending() {
        let (_dir, ctx) = context();
        let router = rpc_router(&ctx);
        let golden = load_golden("sqlite/wave1b_queries.json");

        let mut plain = stream(&router, "orchestration.subscribeShell", json!({}));
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), plain.next())
            .await
            .expect("first item arrives")
            .expect("first item")
            .expect("first item is a value");
        assert_eq!(
            first["kind"], "snapshot",
            "case subscribeShell first item kind"
        );
        assert_eq!(
            golden_ids(&first["snapshot"]["threads"]),
            golden_ids(&golden["shellSnapshot"]["output"]["threads"]),
            "case wave1b subscribeShell snapshot threads"
        );
        assert_eq!(
            golden_ids(&first["snapshot"]["archivedThreads"]),
            golden_ids(&golden["shellSnapshot"]["output"]["archivedThreads"]),
            "case wave1b subscribeShell snapshot archivedThreads"
        );
        assert_eq!(
            first["snapshot"]["projects"], golden["listProjectShells"]["output"],
            "case wave1b subscribeShell snapshot projects"
        );
        assert_eq!(
            first["snapshot"]["schemaVersion"], golden["shellSnapshot"]["output"]["schemaVersion"],
            "case wave1b subscribeShell snapshot schemaVersion"
        );
        assert_eq!(
            first["snapshot"]["snapshotSequence"],
            golden["shellSnapshot"]["output"]["snapshotSequence"],
            "case wave1b subscribeShell snapshot snapshotSequence"
        );
        assert_eq!(
            first["snapshot"]
                .as_object()
                .expect("snapshot object")
                .keys()
                .collect::<Vec<_>>(),
            [
                "schemaVersion",
                "snapshotSequence",
                "threads",
                "archivedThreads",
                "projects"
            ],
            "case wave1b subscribeShell snapshot key order"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), plain.next())
                .await
                .is_err(),
            "case the stream stays pending after the snapshot"
        );

        let mut marked = stream(
            &router,
            "orchestration.subscribeShell",
            json!({ "requestCompletionMarker": true, "afterSequence": 4 }),
        );
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), marked.next())
            .await
            .expect("marked first item arrives")
            .expect("marked first item")
            .expect("marked first item is a value");
        assert_eq!(
            first["kind"], "snapshot",
            "case marked subscribeShell first item"
        );
        let second = tokio::time::timeout(std::time::Duration::from_millis(200), marked.next())
            .await
            .expect("marker arrives")
            .expect("marker item")
            .expect("marker item is a value");
        assert_eq!(
            second,
            json!({ "kind": "synchronized" }),
            "case the completion marker"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), marked.next())
                .await
                .is_err(),
            "case the stream stays pending after the marker"
        );
    }
}
