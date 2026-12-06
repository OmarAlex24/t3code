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

/// The handlers the RPC transport serves. The shell snapshot RPCs stay unserved until the
/// shell-thread projection is ported; the transport fails them closed.
#[must_use]
pub fn rpc_router(ctx: &Arc<ServerContext>) -> RpcRouter {
    let config_context = Arc::clone(ctx);
    let stream_context = Arc::clone(ctx);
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
}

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
            vec!["server.getConfig", "server.probe", "subscribeServerConfig"],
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
