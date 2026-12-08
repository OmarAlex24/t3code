//! Wave 4E provider setup (`provider.*`), ACP Registry (`server.*AcpRegistry*`) and server
//! self-update RPCs.
//!
//! Provider instances come from the built-in drivers plus `settings.providerInstances`. The Rust
//! drivers rely on each CLI's own sign-in, so no instance carries a T3 auth controller: every
//! controller call answers the `ProviderSetupError` TS answers for such an instance, while
//! `provider.auth.subscribe` streams the instance's state so clients can render it. ACP Registry
//! session and provider calls run against the configured agent over a real ACP connection.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde_json::{Map, Value, json};
use t3_provider::acp::AcpConnection;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::ServerContext;
use crate::handlers_subscriptions::{
    Wave4eHub, blocking, defect, iso_now, read_project, read_thread, tagged_fail,
};

const ACP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const ACP_REGISTRY_MAX_AGENTS: usize = 512;
const ACP_REGISTRY_DEFAULT_SEARCH_LIMIT: usize = 50;
const ACP_SEARCH_QUERY_MAX: usize = 120;
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const VERSION_PROBE_OUTPUT_MAX: usize = 64 * 1024;

// ── Provider instances ───────────────────────────────────────────────

/// One provider instance as settings and the built-in drivers define it.
#[derive(Debug, Clone)]
struct ProviderInstance {
    driver: String,
    enabled: bool,
    config: Map<String, Value>,
}

/// `ProviderInstanceId`: a letter, then letters, digits, `_` or `-`, at most 64 characters.
fn is_instance_id(value: &str) -> bool {
    value.len() <= 64
        && value
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn provider_instance(settings: &Map<String, Value>, instance_id: &str) -> Option<ProviderInstance> {
    let saved = settings
        .get("providerInstances")
        .and_then(|instances| instances.get(instance_id))
        .and_then(Value::as_object);
    let builtin = t3_provider::registry::provider_drivers()
        .get(instance_id)
        .cloned();
    let driver = saved
        .and_then(|saved| saved.get("driver"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(builtin)?;
    Some(ProviderInstance {
        driver,
        enabled: saved
            .and_then(|saved| saved.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true),
        config: saved
            .and_then(|saved| saved.get("config"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    })
}

fn setup_error(instance_id: &str, operation: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "ProviderSetupError",
        json!({ "instanceId": instance_id, "operation": operation, "detail": detail }),
    )
}

async fn settings(ctx: &Arc<ServerContext>) -> Result<Map<String, Value>, RpcFailure> {
    crate::handlers_mcp_config::read_settings(Arc::clone(ctx))
        .await
        .map_err(defect)
}

async fn require_instance(
    ctx: &Arc<ServerContext>,
    instance_id: &str,
    operation: &str,
) -> Result<ProviderInstance, RpcFailure> {
    if !is_instance_id(instance_id) {
        return Err(defect(
            "Invalid payload: instanceId is not a provider instance id",
        ));
    }
    provider_instance(&settings(ctx).await?, instance_id).ok_or_else(|| {
        setup_error(
            instance_id,
            operation,
            "This provider instance is no longer available.",
        )
    })
}

/// `ProviderAuthService.getController` for an instance this server holds no controller for.
async fn auth_controller(
    ctx: &Arc<ServerContext>,
    instance_id: &str,
    operation: &str,
) -> Result<Value, RpcFailure> {
    require_instance(ctx, instance_id, operation).await?;
    Err(setup_error(
        instance_id,
        operation,
        "This provider does not support sign-in in T3 Code.",
    ))
}

/// The `ProviderAuthState` of an instance with no T3-held credentials.
fn base_auth_state(instance_id: &str) -> Value {
    json!({
        "instanceId": instance_id,
        "phase": "idle",
        "flowId": null,
        "authorizationUrl": null,
        "expiresAt": null,
        "message": "This provider signs in through its own command-line tool on this machine.",
        "methods": [],
        "credentialOwner": "provider",
    })
}

// ── provider.install.* ───────────────────────────────────────────────

/// `<t3Home>/tools/<driver>`, where managed provider installs live.
fn managed_install_dir(ctx: &ServerContext, driver: &str) -> Option<PathBuf> {
    ctx.paths
        .state_dir
        .parent()
        .map(|home| home.join("tools").join(driver))
}

fn executable_on_path(command: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(command))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| {
                use std::os::unix::fs::PermissionsExt as _;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

/// The first `x.y.z` in `--version` output.
fn parse_version(text: &str) -> Option<String> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '-'))
        .map(|token| token.trim_start_matches('v'))
        .find(|token| {
            let parts: Vec<&str> = token.split('.').collect();
            parts.len() >= 2
                && parts.iter().take(3).all(|part| {
                    !part.is_empty() && part.chars().take_while(char::is_ascii_digit).count() > 0
                })
        })
        .map(str::to_owned)
}

fn executable_version(executable: &Path) -> Option<String> {
    let mut command = tokio::process::Command::new(executable);
    command.arg("--version");
    let output = crate::handlers_subscriptions::run_bounded_blocking(
        command,
        VERSION_PROBE_TIMEOUT,
        VERSION_PROBE_OUTPUT_MAX,
    )
    .ok()?;
    parse_version(&String::from_utf8_lossy(&output.stdout))
        .or_else(|| parse_version(&String::from_utf8_lossy(&output.stderr)))
}

/// `ProviderInstallState` read from the managed folder, the configured binary or `PATH`.
fn install_state(ctx: &ServerContext, instance: &ProviderInstance) -> Value {
    let command = if instance.driver == "antigravity" {
        "agy"
    } else {
        "codex"
    };
    let managed = managed_install_dir(ctx, &instance.driver)
        .map(|dir| dir.join("bin").join(command))
        .filter(|path| path.is_file());
    let configured = instance
        .config
        .get("binaryPath")
        .and_then(Value::as_str)
        .map(t3_contracts::js::js_trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let (executable, source) = match (&managed, configured) {
        (Some(managed), _) => (Some(managed.clone()), Some("managed")),
        (None, Some(path)) if path.is_absolute() => (Some(path), Some("local")),
        (None, Some(path)) => (
            executable_on_path(&path.display().to_string()),
            Some("local"),
        ),
        (None, None) => (executable_on_path(command), Some("local")),
    };
    let installed = executable.as_deref().and_then(executable_version);
    json!({
        "driver": instance.driver,
        "operationId": null,
        "phase": "idle",
        "downloadedBytes": 0,
        "totalBytes": null,
        "version": null,
        "installedVersion": installed,
        "executablePath": executable.map(|path| path.display().to_string()),
        "source": if executable_present(managed.as_ref(), installed.is_some()) { source } else { None },
        "canRemove": managed.is_some(),
        "message": null,
    })
}

fn executable_present(managed: Option<&PathBuf>, version_found: bool) -> bool {
    managed.is_some() || version_found
}

/// `ProviderInstallation.requireInstance`: Codex in managed setup, or Antigravity.
async fn require_installable(
    ctx: &Arc<ServerContext>,
    instance_id: &str,
    operation: &str,
) -> Result<ProviderInstance, RpcFailure> {
    let instance = require_instance(ctx, instance_id, operation)
        .await
        .map_err(|_| {
            setup_error(
                instance_id,
                operation,
                "Managed installation is not available for this provider instance.",
            )
        })?;
    if instance.driver != "codex" && instance.driver != "antigravity" {
        return Err(setup_error(
            instance_id,
            operation,
            "Managed installation is not available for this provider instance.",
        ));
    }
    if instance.driver == "codex"
        && instance.config.get("setupMode").and_then(Value::as_str) != Some("managed")
    {
        return Err(setup_error(
            instance_id,
            operation,
            "Choose managed setup to install Codex in T3 Code.",
        ));
    }
    Ok(instance)
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstanceInput {
    instance_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthStartInput {
    instance_id: String,
    #[serde(default)]
    method_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: decoded for the contract; no controller exists to hand it to.
    return_url: Option<String>,
    #[serde(default)]
    callback_mode: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlowInput {
    instance_id: String,
    flow_id: String,
    #[serde(default)]
    callback_url: Option<String>,
    #[serde(default)]
    interaction_id: Option<String>,
    #[serde(default)]
    response: Option<Value>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MethodInput {
    instance_id: String,
    method_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallCancelInput {
    instance_id: String,
    operation_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportProfileInput {
    instance_id: String,
    profile: Value,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffInput {
    instance_id: String,
    environment_id: String,
    attempt_id: String,
    return_url: String,
    #[allow(dead_code)]
    // reason: decoded for the contract; the import needs a controller this server lacks.
    profile: Option<Value>,
}

/// `SetupOperationId`: trimmed, non-empty, at most 128 characters.
fn check_operation_id(value: &str, field: &str) -> Result<(), RpcFailure> {
    let trimmed = t3_contracts::js::js_trim(value);
    if trimmed.is_empty() || trimmed != value || value.encode_utf16().count() > 128 {
        return Err(defect(format!(
            "Invalid payload: {field} is not a setup operation id"
        )));
    }
    Ok(())
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
fn register_provider_setup(
    router: RpcRouter,
    ctx: &Arc<ServerContext>,
    hub: &Arc<Wave4eHub>,
) -> RpcRouter {
    let start = Arc::clone(ctx);
    let respond = Arc::clone(ctx);
    let complete = Arc::clone(ctx);
    let cancel = Arc::clone(ctx);
    let logout = Arc::clone(ctx);
    let remove_method = Arc::clone(ctx);
    let subscribe = (Arc::clone(ctx), Arc::clone(hub));
    let install_start = Arc::clone(ctx);
    let install_cancel = (Arc::clone(ctx), Arc::clone(hub));
    let install_remove = (Arc::clone(ctx), Arc::clone(hub));
    let install_subscribe = (Arc::clone(ctx), Arc::clone(hub));
    let reconnect = Arc::clone(ctx);
    let import = Arc::clone(ctx);
    let handoff = Arc::clone(ctx);
    router
        .typed_unary("provider.auth.start", move |_context, input: AuthStartInput| {
            let ctx = Arc::clone(&start);
            async move {
                if let Some(method) = &input.method_id {
                    check_operation_id(method, "methodId")?;
                }
                if input.callback_mode.as_deref().is_some_and(|mode| mode != "server" && mode != "client") {
                    return Err::<Value, _>(defect("Invalid payload: callbackMode must be server or client"));
                }
                auth_controller(&ctx, &input.instance_id, "start").await
            }
        })
        .typed_unary("provider.auth.respond", move |_context, input: FlowInput| {
            let ctx = Arc::clone(&respond);
            async move {
                check_operation_id(&input.flow_id, "flowId")?;
                check_operation_id(input.interaction_id.as_deref().unwrap_or_default(), "interactionId")?;
                let kind = input.response.as_ref().and_then(|response| response.get("type")).and_then(Value::as_str);
                if !matches!(kind, Some("browser" | "terminal" | "credentials")) {
                    return Err(defect("Invalid payload: response.type"));
                }
                auth_controller(&ctx, &input.instance_id, "respond").await
            }
        })
        .typed_unary("provider.auth.complete", move |_context, input: FlowInput| {
            let ctx = Arc::clone(&complete);
            async move {
                check_operation_id(&input.flow_id, "flowId")?;
                let callback = input.callback_url.as_deref().map(t3_contracts::js::js_trim).unwrap_or_default();
                if callback.is_empty() || callback.encode_utf16().count() > 16_384 {
                    return Err(defect("Invalid payload: callbackUrl"));
                }
                auth_controller(&ctx, &input.instance_id, "complete").await
            }
        })
        .typed_unary("provider.auth.cancel", move |_context, input: FlowInput| {
            let ctx = Arc::clone(&cancel);
            async move {
                check_operation_id(&input.flow_id, "flowId")?;
                auth_controller(&ctx, &input.instance_id, "cancel").await
            }
        })
        .typed_unary("provider.auth.logout", move |_context, input: InstanceInput| {
            let ctx = Arc::clone(&logout);
            async move { auth_controller(&ctx, &input.instance_id, "logout").await }
        })
        .typed_unary("provider.auth.removeMethod", move |_context, input: MethodInput| {
            let ctx = Arc::clone(&remove_method);
            async move {
                check_operation_id(&input.method_id, "methodId")?;
                auth_controller(&ctx, &input.instance_id, "removeMethod").await
            }
        })
        .typed_stream("provider.auth.subscribe", move |_context, input: InstanceInput| {
            let (ctx, hub) = (Arc::clone(&subscribe.0), Arc::clone(&subscribe.1));
            futures_util::stream::once(async move {
                require_instance(&ctx, &input.instance_id, "subscribe").await?;
                let receiver = hub.provider_auth_receiver();
                let state = hub
                    .provider_auth_state(&input.instance_id)
                    .unwrap_or_else(|| base_auth_state(&input.instance_id));
                Ok::<_, RpcFailure>((input.instance_id, state, receiver))
            })
            .flat_map(|ready| match ready {
                Err(failure) => futures_util::stream::once(async move { Err(failure) }).boxed(),
                Ok((instance_id, state, receiver)) => {
                    let changes = broadcast_for(receiver, instance_id);
                    futures_util::stream::once(async move { Ok(state) }).chain(changes.map(Ok)).boxed()
                }
            })
        })
        .typed_unary("provider.install.start", move |_context, input: InstanceInput| {
            let ctx = Arc::clone(&install_start);
            async move {
                require_installable(&ctx, &input.instance_id, "install").await?;
                Err::<Value, _>(setup_error(
                    &input.instance_id,
                    "install",
                    "This environment cannot download managed provider installs yet. Install the provider's CLI and choose local setup.",
                ))
            }
        })
        .typed_unary("provider.install.cancel", move |_context, input: InstallCancelInput| {
            let (ctx, hub) = (Arc::clone(&install_cancel.0), Arc::clone(&install_cancel.1));
            async move {
                check_operation_id(&input.operation_id, "operationId")?;
                let instance = require_installable(&ctx, &input.instance_id, "cancel").await?;
                let running = hub
                    .provider_install_state(&input.instance_id)
                    .filter(|state| state.get("operationId").and_then(Value::as_str) == Some(input.operation_id.as_str()));
                if running.is_none() {
                    return Err(setup_error(&input.instance_id, "cancel", "That installation is no longer running."));
                }
                let reader = Arc::clone(&ctx);
                let state = blocking(move || install_state(&reader, &instance)).await?;
                hub.publish_provider_install(&input.instance_id, state.clone());
                Ok(state)
            }
        })
        .typed_unary("provider.install.remove", move |_context, input: InstanceInput| {
            let (ctx, hub) = (Arc::clone(&install_remove.0), Arc::clone(&install_remove.1));
            async move {
                let instance = require_installable(&ctx, &input.instance_id, "remove").await?;
                let directory = managed_install_dir(&ctx, &instance.driver)
                    .filter(|directory| directory.is_dir())
                    .ok_or_else(|| setup_error(&input.instance_id, "remove", "There is no managed installation to remove."))?;
                let reader = Arc::clone(&ctx);
                let instance_id = input.instance_id.clone();
                let state = blocking(move || {
                    std::fs::remove_dir_all(&directory)
                        .map_err(|error| setup_error(&instance_id, "remove", &format!("Could not remove the installation: {error}")))?;
                    Ok::<_, RpcFailure>(install_state(&reader, &instance))
                })
                .await??;
                hub.publish_provider_install(&input.instance_id, state.clone());
                Ok::<_, RpcFailure>(state)
            }
        })
        .typed_stream("provider.install.subscribe", move |_context, input: InstanceInput| {
            let (ctx, hub) = (Arc::clone(&install_subscribe.0), Arc::clone(&install_subscribe.1));
            futures_util::stream::once(async move {
                let instance = require_installable(&ctx, &input.instance_id, "subscribe").await?;
                let receiver = hub.provider_install_receiver();
                let state = if let Some(state) = hub.provider_install_state(&input.instance_id) {
                    state
                } else {
                    let reader = Arc::clone(&ctx);
                    let state = blocking(move || install_state(&reader, &instance)).await?;
                    hub.publish_provider_install(&input.instance_id, state.clone());
                    state
                };
                Ok::<_, RpcFailure>((input.instance_id, state, receiver))
            })
            .flat_map(|ready| match ready {
                Err(failure) => futures_util::stream::once(async move { Err(failure) }).boxed(),
                Ok((instance_id, state, receiver)) => {
                    let changes = broadcast_for(receiver, instance_id);
                    futures_util::stream::once(async move { Ok(state) }).chain(changes.map(Ok)).boxed()
                }
            })
        })
        .typed_unary("provider.chatgpt.reconnect-profile", move |_context, input: MethodInput| {
            let ctx = Arc::clone(&reconnect);
            async move {
                let instance = require_instance(&ctx, &input.instance_id, "export").await?;
                let _ = instance;
                Err::<Value, _>(setup_error(&input.instance_id, "export", "This provider does not support ChatGPT profile transfer."))
            }
        })
        .typed_unary("provider.chatgpt.import-profile", move |_context, input: ImportProfileInput| {
            let ctx = Arc::clone(&import);
            async move {
                let tokens = input.profile.pointer("/credentials/accessToken").and_then(Value::as_str);
                let client = input.profile.pointer("/registration/clientId").and_then(Value::as_str);
                if tokens.is_none_or(str::is_empty) || !client.is_some_and(|id| id.starts_with("oaiapp_")) {
                    return Err(defect("Invalid payload: profile is not a ChatGPT transferred profile"));
                }
                require_instance(&ctx, &input.instance_id, "import").await?;
                Err::<Value, _>(setup_error(&input.instance_id, "import", "This provider does not support ChatGPT profile transfer."))
            }
        })
        .typed_stream("provider.chatgpt.handoff.subscribe", move |_context, input: HandoffInput| {
            let ctx = Arc::clone(&handoff);
            futures_util::stream::once(async move {
                if input.attempt_id.encode_utf16().count() > 128 || input.return_url.encode_utf16().count() > 4096 {
                    return Err::<Value, _>(defect("Invalid payload: attemptId or returnUrl is too long"));
                }
                if input.environment_id.trim().is_empty() {
                    return Err(defect("Invalid payload: environmentId"));
                }
                require_instance(&ctx, &input.instance_id, "handoff").await?;
                Err(setup_error(&input.instance_id, "handoff", "This provider does not support ChatGPT profile transfer."))
            })
        })
}

/// The changes a broadcast carries for one instance.
fn broadcast_for(
    receiver: tokio::sync::broadcast::Receiver<(String, Value)>,
    instance_id: String,
) -> impl Stream<Item = Value> + Send {
    futures_util::stream::unfold(
        (receiver, instance_id),
        |(mut receiver, instance_id)| async move {
            loop {
                match receiver.recv().await {
                    Ok((instance, state)) if instance == instance_id => {
                        return Some((state, (receiver, instance_id)));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    )
}

// ── provider.consumeResetCredit / uploadFeedback / mcpSignIn ─────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
// reason: the field names are the TS wire keys.
#[allow(clippy::struct_field_names)]
struct ConsumeResetCreditInput {
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: no provider driver of this server banks reset credits.
    credit_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadFeedbackInput {
    thread_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: forwarded only to a provider that accepts uploads.
    reason: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpSignInInput {
    thread_id: String,
    provider_thread_id: String,
    server: String,
    #[serde(default)]
    callback_url: Option<String>,
}

/// The provider threads of a thread: `(id, driver, sessionId)` with the active one first.
async fn provider_threads(
    ctx: &ServerContext,
    thread_id: &str,
    active: Option<&str>,
) -> Result<Vec<(String, String, Option<String>)>, RpcFailure> {
    let thread = thread_id.to_owned();
    let mut rows: Vec<(String, String, Option<String>)> = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT provider_thread_id, payload_json FROM orchestration_v2_projection_provider_threads \
                 WHERE thread_id = ?1 ORDER BY rowid",
            )?;
            let rows = statement
                .query_map([&thread], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
        .map_err(defect)?
        .into_iter()
        .map(|(id, payload)| {
            let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            let driver = payload.get("driver").or_else(|| payload.get("provider")).and_then(Value::as_str).unwrap_or("unknown").to_owned();
            let session = payload.get("providerSessionId").and_then(Value::as_str).map(str::to_owned);
            (id, driver, session)
        })
        .collect();
    if let Some(active) = active
        && let Some(position) = rows.iter().position(|(id, ..)| id == active)
    {
        let row = rows.remove(position);
        rows.insert(0, row);
    } else {
        rows.reverse();
    }
    Ok(rows)
}

/// Whether the provider session is still live in the projection.
async fn session_running(ctx: &ServerContext, session_id: &str) -> Result<bool, RpcFailure> {
    let session = session_id.to_owned();
    ctx.pool
        .read(move |conn| {
            let status = conn.query_row(
                "SELECT status FROM orchestration_v2_projection_provider_sessions WHERE provider_session_id = ?1",
                [&session],
                |row| row.get::<_, String>(0),
            );
            match status {
                Ok(status) => Ok(status != "stopped" && status != "error"),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
                Err(other) => Err(t3_sqlite::error::SqliteError::Sqlite(other)),
            }
        })
        .await
        .map_err(defect)
}

async fn upload_feedback(
    ctx: &ServerContext,
    input: UploadFeedbackInput,
) -> Result<Value, RpcFailure> {
    let fail = |cause: &str| {
        tagged_fail(
            "ProviderUploadFeedbackError",
            json!({ "threadId": input.thread_id, "cause": cause }),
        )
    };
    let thread = read_thread(ctx, &input.thread_id)
        .await?
        .ok_or_else(|| fail("The thread was not found."))?;
    let active = thread
        .payload
        .get("activeProviderThreadId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let threads = provider_threads(ctx, &input.thread_id, active.as_deref()).await?;
    let Some((_, driver, Some(session))) = threads.into_iter().next() else {
        return Err(fail("No provider session has run in this thread yet."));
    };
    if !session_running(ctx, &session).await? {
        return Err(fail(
            "The provider session is no longer running. Send a message first.",
        ));
    }
    Err(fail(&format!(
        "Provider '{driver}' does not support feedback uploads."
    )))
}

async fn mcp_sign_in(
    ctx: &ServerContext,
    input: McpSignInInput,
    completing: bool,
) -> Result<Value, RpcFailure> {
    let fail = |detail: &str| {
        tagged_fail(
            "ProviderMcpSignInError",
            json!({ "server": input.server, "detail": detail }),
        )
    };
    let server = t3_contracts::js::js_trim(&input.server);
    if server.is_empty() || server.encode_utf16().count() > 256 {
        return Err(defect("Invalid payload: server"));
    }
    if completing {
        let callback = input
            .callback_url
            .as_deref()
            .map(t3_contracts::js::js_trim)
            .unwrap_or_default();
        if callback.is_empty() || callback.encode_utf16().count() > 16_384 {
            return Err(defect("Invalid payload: callbackUrl"));
        }
    }
    read_thread(ctx, &input.thread_id)
        .await?
        .ok_or_else(|| fail("The thread was not found."))?;
    let threads = provider_threads(ctx, &input.thread_id, None).await?;
    let Some((_, driver, session)) = threads
        .into_iter()
        .find(|(id, ..)| *id == input.provider_thread_id)
    else {
        return Err(fail("That agent session does not belong to this thread."));
    };
    let running = match &session {
        Some(session) => session_running(ctx, session).await?,
        None => false,
    };
    if !running {
        return Err(fail(
            "The agent's session is not running. Send a message to start it, then sign in.",
        ));
    }
    if completing {
        return Err(fail(&format!(
            "No sign-in to {server} is waiting. Start it again."
        )));
    }
    Err(fail(&format!(
        "Provider '{driver}' cannot sign in to MCP servers from T3 Code."
    )))
}

fn register_provider_requests(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let credit = Arc::clone(ctx);
    let feedback = Arc::clone(ctx);
    let sign_in = Arc::clone(ctx);
    let sign_in_complete = Arc::clone(ctx);
    router
        .typed_unary("provider.consumeResetCredit", move |_context, input: ConsumeResetCreditInput| {
            let ctx = Arc::clone(&credit);
            async move {
                if let Some(source) = input.source_id {
                    return Err::<Value, _>(tagged_fail(
                        "UsageLimitSourceError",
                        json!({ "detail": format!("Usage limit source {source} is not connected on this environment.") }),
                    ));
                }
                let instance_id = input.instance_id.ok_or_else(|| defect("Invalid payload: instanceId or sourceId is required"))?;
                if !is_instance_id(&instance_id) {
                    return Err(defect("Invalid payload: instanceId"));
                }
                let instance = provider_instance(&settings(&ctx).await?, &instance_id);
                let detail = match instance {
                    None => "Provider instance not found.",
                    Some(instance) if !instance.enabled => "This provider is disabled.",
                    Some(_) => "This provider does not bank reset credits.",
                };
                Err(setup_error(&instance_id, "consume-reset-credit", detail))
            }
        })
        .typed_unary("provider.uploadFeedback", move |_context, input: UploadFeedbackInput| {
            let ctx = Arc::clone(&feedback);
            async move { upload_feedback(&ctx, input).await }
        })
        .typed_unary("provider.mcpSignIn.start", move |_context, input: McpSignInInput| {
            let ctx = Arc::clone(&sign_in);
            async move { mcp_sign_in(&ctx, input, false).await }
        })
        .typed_unary("provider.mcpSignIn.complete", move |_context, input: McpSignInInput| {
            let ctx = Arc::clone(&sign_in_complete);
            async move { mcp_sign_in(&ctx, input, true).await }
        })
}

// ── ACP Registry ─────────────────────────────────────────────────────

fn acp_error(reason: &str, message: &str) -> RpcFailure {
    tagged_fail(
        "AcpRegistryOperationError",
        json!({ "reason": reason, "message": message }),
    )
}

/// `AcpRegistryAgentId`.
fn is_agent_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_lowercase() | value.as_bytes()[0].is_ascii_digit()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn t3_home(ctx: &ServerContext) -> PathBuf {
    ctx.paths
        .state_dir
        .parent()
        .map_or_else(|| ctx.paths.state_dir.clone(), Path::to_path_buf)
}

fn registry_cache_path(ctx: &ServerContext) -> PathBuf {
    t3_home(ctx)
        .join("caches")
        .join("acp-registry")
        .join("registry.json")
}

/// The platform keys a registry `binary` distribution may use for this host.
fn platform_targets() -> Vec<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = std::env::consts::ARCH;
    let libc = if cfg!(target_env = "musl") {
        "-musl"
    } else {
        ""
    };
    vec![format!("{os}-{arch}{libc}")]
}

/// A `<tools>/<agentId>/<version>/<entry>` folder name the managed binary cache owns.
fn is_platform_target_dir(name: &str) -> bool {
    let Some((os, rest)) = name.split_once('-') else {
        return false;
    };
    let arch = rest.strip_suffix("-musl").unwrap_or(rest);
    matches!(os, "darwin" | "linux" | "windows") && matches!(arch, "aarch64" | "x86_64")
}

/// `<tools>/<agentId>/<version>/<platform-target>`: where a prepared binary agent lives.
fn binary_install_root(ctx: &ServerContext, agent_id: &str, version: &str) -> PathBuf {
    let version_root = t3_home(ctx)
        .join("tools")
        .join(agent_id)
        .join(urlencode(version));
    let targets = platform_targets();
    targets
        .iter()
        .map(|target| version_root.join(target))
        .find(|root| root.is_dir())
        .unwrap_or_else(|| version_root.join(targets.first().map_or("", String::as_str)))
}

/// Whether a saved registry-managed provider instance still runs `agent_id`.
fn agent_is_referenced(settings: &Map<String, Value>, agent_id: &str) -> bool {
    settings
        .get("providerInstances")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|instances| instances.values())
        .filter(|instance| instance.get("driver").and_then(Value::as_str) == Some("acpRegistry"))
        .filter_map(|instance| instance.get("config").and_then(Value::as_object))
        .any(|config| {
            config.get("source").and_then(Value::as_str) != Some("local")
                && config
                    .get("agentId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| t3_contracts::js::js_trim(id) == agent_id)
        })
}

/// Removes the agent's platform binaries and the folders they leave empty; `true` when any went.
fn remove_managed_binaries(agent_root: &Path) -> std::io::Result<bool> {
    let is_real_dir = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
    };
    if !is_real_dir(agent_root) {
        return Ok(false);
    }
    let is_empty =
        |path: &Path| std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none());
    let mut removed = false;
    for version in std::fs::read_dir(agent_root)?.flatten() {
        let version_root = version.path();
        if !is_real_dir(&version_root) {
            continue;
        }
        for entry in std::fs::read_dir(&version_root)?.flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(is_platform_target_dir) {
                continue;
            }
            let path = entry.path();
            if is_real_dir(&path) {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            removed = true;
        }
        if is_empty(&version_root) {
            std::fs::remove_dir(&version_root)?;
        }
    }
    if is_empty(agent_root) {
        std::fs::remove_dir(agent_root)?;
    }
    Ok(removed)
}

/// The registry agents the cached index lists.
fn cached_registry(ctx: &ServerContext) -> Result<Vec<Value>, RpcFailure> {
    let text = std::fs::read_to_string(registry_cache_path(ctx)).map_err(|_| {
        acp_error(
            "registry_unavailable",
            "The ACP Registry has not been downloaded on this environment.",
        )
    })?;
    let index: Value = serde_json::from_str(&text).map_err(|_| {
        acp_error(
            "registry_unavailable",
            "The cached ACP Registry index is unreadable.",
        )
    })?;
    Ok(index
        .get("agents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|agent| {
            agent
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(is_agent_id)
        })
        .take(ACP_REGISTRY_MAX_AGENTS * 4)
        .collect())
}

/// `(kind, binary target or package)` of the first distribution this host can run.
fn compatible_distribution(agent: &Value) -> Option<(&'static str, Value)> {
    let distribution = agent.get("distribution")?;
    if let Some(binary) = distribution.get("binary") {
        for target in platform_targets() {
            if let Some(entry) = binary.get(&target) {
                return Some(("binary", entry.clone()));
            }
        }
    }
    for (kind, runner) in [("npx", "npx"), ("uvx", "uvx")] {
        if let Some(entry) = distribution.get(kind)
            && executable_on_path(runner).is_some()
        {
            return Some((if kind == "npx" { "npx" } else { "uvx" }, entry.clone()));
        }
    }
    None
}

/// `searchRank`: lower ranks sort first; `None` drops the agent.
fn search_rank(agent: &Value, query: &str) -> Option<u32> {
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return Some(100);
    }
    let text = |key: &str| {
        agent
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase()
    };
    let (id, name, description) = (text("id"), text("name"), text("description"));
    let authors = agent
        .get("authors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let terms: Vec<&str> = normalized.split_whitespace().collect();
    if id == normalized || name == normalized {
        return Some(0);
    }
    if id.starts_with(&normalized) || name.starts_with(&normalized) {
        return Some(10);
    }
    let identity = format!("{id} {name}");
    let tokens: Vec<&str> = identity
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    if terms
        .iter()
        .all(|term| tokens.iter().any(|token| token.starts_with(term)))
    {
        return Some(20);
    }
    if terms
        .iter()
        .all(|term| id.contains(term) || name.contains(term))
    {
        return Some(30);
    }
    if terms.iter().all(|term| authors.contains(term)) {
        return Some(40);
    }
    let everything = format!("{id} {name} {authors} {description}");
    terms
        .iter()
        .all(|term| everything.contains(term))
        .then_some(50)
}

fn clip(value: Option<&Value>, max: usize) -> Value {
    value
        .and_then(Value::as_str)
        .filter(|text| text.encode_utf16().count() <= max)
        .map_or(Value::Null, Value::from)
}

fn search_registry(ctx: &ServerContext, query: &str, limit: usize) -> Result<Value, RpcFailure> {
    let mut ranked: Vec<(u32, String, String, Value, &'static str, bool)> = cached_registry(ctx)?
        .into_iter()
        .filter_map(|agent| {
            let rank = search_rank(&agent, query)?;
            let (kind, target) = compatible_distribution(&agent)?;
            let name = agent.get("name").and_then(Value::as_str)?.to_owned();
            let id = agent.get("id").and_then(Value::as_str)?.to_owned();
            let sha = kind == "binary" && target.get("sha256").and_then(Value::as_str).is_some();
            Some((rank, name, id, agent, kind, sha))
        })
        .collect();
    ranked.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
            .then_with(|| left.2.cmp(&right.2))
    });
    let agents: Vec<Value> = ranked
        .into_iter()
        .take(limit)
        .map(|(_, name, id, agent, kind, sha)| {
            json!({
                "id": id,
                "name": name,
                "version": agent.get("version").and_then(Value::as_str).unwrap_or("0.0.0"),
                "description": agent.get("description").and_then(Value::as_str).unwrap_or_default(),
                "authors": agent.get("authors").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().take(16).collect::<Vec<_>>(),
                "license": clip(agent.get("license"), 128),
                "website": clip(agent.get("website"), 2048),
                "repository": clip(agent.get("repository"), 2048),
                "icon": clip(agent.get("icon"), 2048),
                "distribution": kind,
                "integrity": if sha { "sha256" } else { "registry" },
            })
        })
        .collect();
    Ok(json!({ "agents": agents }))
}

fn prepare_agent(ctx: &ServerContext, agent_id: &str) -> Result<Value, RpcFailure> {
    let agent = cached_registry(ctx)?
        .into_iter()
        .find(|agent| agent.get("id").and_then(Value::as_str) == Some(agent_id))
        .ok_or_else(|| {
            acp_error(
                "agent_not_found",
                &format!("The ACP Registry has no agent {agent_id}."),
            )
        })?;
    let version = agent
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0")
        .to_owned();
    let (kind, _) = compatible_distribution(&agent).ok_or_else(|| {
        acp_error(
            "unsupported_platform",
            &format!(
                "ACP Registry agent {agent_id} has no compatible distribution for this machine."
            ),
        )
    })?;
    if kind == "binary" {
        let installed = binary_install_root(ctx, agent_id, &version);
        if !installed.is_dir() {
            return Err(acp_error(
                "download_failed",
                "This environment cannot download ACP Registry archives yet.",
            ));
        }
    }
    Ok(json!({ "agentId": agent_id, "version": version, "distribution": kind, "prepared": true }))
}

fn urlencode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// The command an `acpRegistry` instance launches.
// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
fn agent_command(
    ctx: &ServerContext,
    instance: &ProviderInstance,
) -> Result<(String, Vec<String>), RpcFailure> {
    let config = &instance.config;
    let text = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_str)
            .map(t3_contracts::js::js_trim)
            .unwrap_or_default()
            .to_owned()
    };
    let args: Vec<String> = config
        .get("commandArgs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let command_path = text("commandPath");
    if config.get("source").and_then(Value::as_str) == Some("local") {
        if command_path.is_empty() {
            return Err(acp_error(
                "agent_not_configured",
                "Set the local ACP command for this provider.",
            ));
        }
        return Ok((command_path, args));
    }
    let agent_id = text("agentId");
    if agent_id.is_empty() {
        return Err(acp_error(
            "agent_not_configured",
            "Choose an ACP Registry agent for this provider.",
        ));
    }
    let agent = cached_registry(ctx)?
        .into_iter()
        .find(|agent| agent.get("id").and_then(Value::as_str) == Some(agent_id.as_str()))
        .ok_or_else(|| {
            acp_error(
                "agent_not_found",
                &format!("The ACP Registry has no agent {agent_id}."),
            )
        })?;
    let (kind, target) = compatible_distribution(&agent).ok_or_else(|| {
        acp_error(
            "unsupported_platform",
            "This agent has no distribution for this machine.",
        )
    })?;
    let package_args = |target: &Value| -> Vec<String> {
        target
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    match kind {
        "npx" | "uvx" => {
            let package = target
                .get("package")
                .and_then(Value::as_str)
                .filter(|package| !package.starts_with('-'))
                .ok_or_else(|| {
                    acp_error(
                        "unsupported_distribution",
                        "The registry entry names no package.",
                    )
                })?;
            let mut full = if kind == "npx" {
                vec!["--yes".to_owned(), package.to_owned()]
            } else {
                vec![package.to_owned()]
            };
            full.extend(package_args(&target));
            Ok((
                if command_path.is_empty() {
                    kind.to_owned()
                } else {
                    command_path
                },
                full,
            ))
        }
        _ => {
            let version = agent
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("0.0.0");
            let cmd = target
                .get("cmd")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let root = binary_install_root(ctx, &agent_id, version);
            let executable = root.join(cmd.trim_start_matches("./"));
            let confined = std::fs::canonicalize(&root).ok().and_then(|root| {
                std::fs::canonicalize(&executable)
                    .ok()
                    .filter(|real| crate::fs_ops::is_within_root_inclusive(&root, real))
            });
            let executable = if command_path.is_empty() {
                confined
                    .ok_or_else(|| {
                        acp_error("agent_not_configured", "Prepare the agent before using it.")
                    })?
                    .display()
                    .to_string()
            } else {
                command_path
            };
            Ok((executable, package_args(&target)))
        }
    }
}

/// An initialized ACP connection to the instance's agent in the project's folder.
struct AgentSession {
    connection: AcpConnection,
    capabilities: Value,
}

impl AgentSession {
    async fn request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, t3_provider::acp::AcpError> {
        match tokio::time::timeout(ACP_REQUEST_TIMEOUT, self.connection.request(method, params))
            .await
        {
            Ok(result) => result,
            Err(_) => Err(t3_provider::acp::AcpError::Closed),
        }
    }

    fn has(&self, pointer: &str) -> bool {
        self.capabilities
            .pointer(pointer)
            .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
    }
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        // The connection kills the agent's process group when it is dropped.
    }
}

/// `{ instance, project root }` an ACP Registry call targets.
async fn acp_target(
    ctx: &Arc<ServerContext>,
    instance_id: &str,
    project_id: Option<&str>,
) -> Result<(ProviderInstance, Option<String>), RpcFailure> {
    if !is_instance_id(instance_id) {
        return Err(defect("Invalid payload: instanceId"));
    }
    let instance = provider_instance(&settings(ctx).await?, instance_id)
        .filter(|instance| instance.driver == "acpRegistry")
        .ok_or_else(|| {
            acp_error(
                "instance_not_found",
                "This ACP provider instance is not configured.",
            )
        })?;
    let root = match project_id {
        Some(project_id) => Some(
            read_project(ctx, project_id)
                .await?
                .ok_or_else(|| acp_error("project_not_found", "The project was not found."))?
                .workspace_root,
        ),
        None => None,
    };
    Ok((instance, root))
}

async fn open_agent(
    ctx: &ServerContext,
    instance: &ProviderInstance,
    cwd: Option<&str>,
    failure: &str,
) -> Result<AgentSession, RpcFailure> {
    let (program, args) = agent_command(ctx, instance)?;
    let env: Vec<(String, String)> = instance
        .config
        .get("environment")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                entry.get("name")?.as_str()?.to_owned(),
                entry.get("value")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    let (connection, _incoming) =
        AcpConnection::spawn(&program, &args, cwd.map(Path::new), &env)
            .map_err(|error| acp_error(failure, &format!("Could not start the agent: {error}")))?;
    let initialized = tokio::time::timeout(
        ACP_REQUEST_TIMEOUT,
        connection.request(
            "initialize",
            json!({ "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": { "name": "t3-code", "version": crate::SERVER_VERSION } }),
        ),
    )
    .await
    .map_err(|_| acp_error(failure, "The agent did not answer initialize in time."))?
    .map_err(|error| acp_error(failure, &format!("The agent refused initialize: {error}")))?;
    Ok(AgentSession {
        connection,
        capabilities: initialized
            .get("agentCapabilities")
            .cloned()
            .unwrap_or(Value::Null),
    })
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpSearchInput {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentIdInput {
    agent_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlAuthInput {
    instance_id: String,
    elicitation_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpProjectInput {
    instance_id: String,
    project_id: String,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    provider_id: Option<String>,
    #[serde(default)]
    api_type: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    headers: Option<Map<String, Value>>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: the imported thread is titled by the orchestration importer.
    title: Option<Value>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `title`.
    updated_at: Option<Value>,
}

fn non_blank_field<'a>(
    value: Option<&'a str>,
    field: &str,
    max: usize,
) -> Result<&'a str, RpcFailure> {
    let value = value.map(t3_contracts::js::js_trim).unwrap_or_default();
    if value.is_empty() || value.encode_utf16().count() > max {
        return Err(defect(format!("Invalid payload: {field}")));
    }
    Ok(value)
}

async fn list_sessions(
    ctx: &Arc<ServerContext>,
    input: AcpProjectInput,
) -> Result<Value, RpcFailure> {
    if input
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.len() > 65_536)
    {
        return Err(defect("Invalid payload: cursor is too long"));
    }
    let (instance, root) = acp_target(ctx, &input.instance_id, Some(&input.project_id)).await?;
    let root = root.unwrap_or_default();
    let agent = open_agent(ctx, &instance, Some(&root), "probe_failed").await?;
    if !agent.has("/sessionCapabilities/list") {
        return Err(acp_error(
            "session_list_unsupported",
            "This agent cannot list its sessions.",
        ));
    }
    let mut params = json!({ "cwd": root });
    if let Some(cursor) = &input.cursor {
        params["cursor"] = Value::from(cursor.clone());
    }
    let listed = agent
        .request("session/list", params)
        .await
        .map_err(|error| {
            acp_error(
                "probe_failed",
                &format!("The agent could not list sessions: {error}"),
            )
        })?;
    let sessions: Vec<Value> = listed
        .get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|session| {
            let id = session.get("sessionId").and_then(Value::as_str).map(t3_contracts::js::js_trim).filter(|id| !id.is_empty() && id.len() <= 1024)?;
            let cwd = session.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.trim().is_empty()).unwrap_or(root.as_str());
            Some(json!({
                "sessionId": id,
                "cwd": cwd,
                "additionalDirectories": session.get("additionalDirectories").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().take(32).collect::<Vec<_>>(),
                "title": clip(session.get("title"), 1024),
                "updatedAt": clip(session.get("updatedAt"), 128),
                "importedThreadId": null,
            }))
        })
        .take(256)
        .collect();
    let next = listed
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty());
    let mut result = json!({
        "sessions": sessions,
        "nextCursor": next.filter(|cursor| cursor.len() <= 2048),
        "canLoad": agent.capabilities.get("loadSession") == Some(&Value::Bool(true)),
        "canResume": agent.has("/sessionCapabilities/resume"),
        "canDelete": agent.has("/sessionCapabilities/delete"),
    });
    if let Some(cursor) = next.filter(|cursor| cursor.len() > 2048 && cursor.len() <= 65_536) {
        result["longNextCursor"] = Value::from(cursor);
    }
    Ok(result)
}

async fn delete_session(
    ctx: &Arc<ServerContext>,
    input: AcpProjectInput,
) -> Result<Value, RpcFailure> {
    let session = non_blank_field(input.session_id.as_deref(), "sessionId", 1024)?.to_owned();
    let (instance, root) = acp_target(ctx, &input.instance_id, Some(&input.project_id)).await?;
    let agent = open_agent(ctx, &instance, root.as_deref(), "session_delete_failed").await?;
    if !agent.has("/sessionCapabilities/delete") {
        return Err(acp_error(
            "session_delete_unsupported",
            "This agent cannot delete its sessions.",
        ));
    }
    agent
        .request("session/delete", json!({ "sessionId": session }))
        .await
        .map_err(|error| {
            acp_error(
                "session_delete_failed",
                &format!("The agent could not delete the session: {error}"),
            )
        })?;
    Ok(json!({ "deleted": true }))
}

async fn import_session(
    ctx: &Arc<ServerContext>,
    input: AcpProjectInput,
) -> Result<Value, RpcFailure> {
    non_blank_field(input.session_id.as_deref(), "sessionId", 1024)?;
    let (instance, root) = acp_target(ctx, &input.instance_id, Some(&input.project_id)).await?;
    let agent = open_agent(ctx, &instance, root.as_deref(), "session_import_failed").await?;
    let can_load = agent.capabilities.get("loadSession") == Some(&Value::Bool(true));
    if !can_load && !agent.has("/sessionCapabilities/resume") {
        return Err(acp_error(
            "session_resume_unsupported",
            "This agent cannot reopen its sessions.",
        ));
    }
    Err(acp_error(
        "session_import_failed",
        "This environment cannot copy an agent session's history into a thread yet.",
    ))
}

fn provider_entry(entry: &Value) -> Option<Value> {
    let id = entry
        .get("providerId")
        .or_else(|| entry.get("id"))
        .and_then(Value::as_str)?
        .trim();
    if id.is_empty() || id.len() > 256 {
        return None;
    }
    let supported: Vec<Value> = entry
        .get("supported")
        .or_else(|| entry.get("apiTypes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|protocol| !protocol.trim().is_empty() && protocol.len() <= 64)
        .take(16)
        .map(Value::from)
        .collect();
    let current = entry.get("current").and_then(|current| {
        Some(json!({
            "apiType": current.get("apiType")?.as_str()?,
            "baseUrl": current.get("baseUrl")?.as_str()?,
        }))
    });
    Some(json!({
        "providerId": id,
        "supported": supported,
        "required": entry.get("required").and_then(Value::as_bool).unwrap_or(false),
        "current": current,
    }))
}

async fn providers_call(
    ctx: &Arc<ServerContext>,
    input: AcpProjectInput,
    method: &str,
) -> Result<Value, RpcFailure> {
    let (instance, root) = acp_target(ctx, &input.instance_id, Some(&input.project_id)).await?;
    let failure = if method == "providers/list" {
        "providers_list_failed"
    } else {
        "provider_configuration_failed"
    };
    let params = match method {
        "providers/list" => json!({}),
        "providers/set" => {
            let provider = non_blank_field(input.provider_id.as_deref(), "providerId", 256)?;
            let api_type = non_blank_field(input.api_type.as_deref(), "apiType", 64)?;
            let base_url = input.base_url.as_deref().unwrap_or_default();
            if base_url.len() > 2048 {
                return Err(defect("Invalid payload: baseUrl"));
            }
            let parsed = url::Url::parse(base_url).map_err(|_| {
                acp_error(
                    "provider_configuration_failed",
                    "The base URL is not a URL.",
                )
            })?;
            if !matches!(parsed.scheme(), "https" | "http") {
                return Err(acp_error(
                    "provider_configuration_failed",
                    "The base URL must use http or https.",
                ));
            }
            let mut params =
                json!({ "providerId": provider, "apiType": api_type, "baseUrl": base_url });
            if let Some(headers) = &input.headers {
                if headers.iter().any(|(name, value)| {
                    name.trim().is_empty()
                        || name.len() > 128
                        || value.as_str().is_none_or(|value| value.len() > 8192)
                }) {
                    return Err(defect("Invalid payload: headers"));
                }
                params["headers"] = Value::Object(headers.clone());
            }
            params
        }
        _ => {
            json!({ "providerId": non_blank_field(input.provider_id.as_deref(), "providerId", 256)? })
        }
    };
    let agent = open_agent(ctx, &instance, root.as_deref(), failure).await?;
    if !agent.has("/providers") {
        return Err(acp_error(
            "providers_unsupported",
            "This agent does not let T3 Code configure its model providers.",
        ));
    }
    let answer = agent
        .request(method, params)
        .await
        .map_err(|error| acp_error(failure, &format!("The agent refused {method}: {error}")))?;
    Ok(match method {
        "providers/list" => json!({
            "providers": answer.get("providers").and_then(Value::as_array).into_iter().flatten().filter_map(provider_entry).take(64).collect::<Vec<_>>(),
        }),
        "providers/set" => json!({ "configured": true }),
        _ => json!({ "disabled": true }),
    })
}

async fn logout_agent(
    ctx: &Arc<ServerContext>,
    hub: &Wave4eHub,
    instance_id: &str,
) -> Result<Value, RpcFailure> {
    let (instance, _) = acp_target(ctx, instance_id, None).await?;
    let agent = open_agent(ctx, &instance, None, "logout_failed").await?;
    if !agent.has("/auth/logout") {
        return Err(acp_error(
            "logout_unsupported",
            "This agent cannot sign out from T3 Code.",
        ));
    }
    let answer = match agent.request("auth/logout", json!({})).await {
        Err(t3_provider::acp::AcpError::Rpc { code: -32601, .. }) => {
            agent.request("logout", json!({})).await
        }
        other => other,
    };
    answer.map_err(|error| {
        acp_error(
            "logout_failed",
            &format!("The agent could not sign out: {error}"),
        )
    })?;
    hub.clear_acp_url_auth(instance_id);
    Ok(json!({ "loggedOut": true }))
}

fn register_acp_registry(
    router: RpcRouter,
    ctx: &Arc<ServerContext>,
    hub: &Arc<Wave4eHub>,
) -> RpcRouter {
    let search = Arc::clone(ctx);
    let prepare = Arc::clone(ctx);
    let uninstall = Arc::clone(ctx);
    let accept = Arc::clone(hub);
    let list = Arc::clone(ctx);
    let import = Arc::clone(ctx);
    let delete = Arc::clone(ctx);
    let list_providers = Arc::clone(ctx);
    let set_provider = Arc::clone(ctx);
    let disable_provider = Arc::clone(ctx);
    let logout = (Arc::clone(ctx), Arc::clone(hub));
    router
        .typed_unary("server.searchAcpRegistry", move |_context, input: AcpSearchInput| {
            let ctx = Arc::clone(&search);
            async move {
                let query = t3_contracts::js::js_trim(&input.query).to_owned();
                if query.encode_utf16().count() > ACP_SEARCH_QUERY_MAX || input.limit.is_some_and(|limit| limit == 0 || limit > ACP_REGISTRY_MAX_AGENTS) {
                    return Err(defect("Invalid payload: query or limit"));
                }
                let limit = input.limit.unwrap_or(ACP_REGISTRY_DEFAULT_SEARCH_LIMIT);
                blocking(move || search_registry(&ctx, &query, limit)).await?
            }
        })
        .typed_unary("server.prepareAcpRegistryAgent", move |_context, input: AgentIdInput| {
            let ctx = Arc::clone(&prepare);
            async move {
                if !is_agent_id(&input.agent_id) {
                    return Err(defect("Invalid payload: agentId"));
                }
                blocking(move || prepare_agent(&ctx, &input.agent_id)).await?
            }
        })
        .typed_unary("server.uninstallAcpRegistryManagedBinary", move |_context, input: AgentIdInput| {
            let ctx = Arc::clone(&uninstall);
            async move {
                if !is_agent_id(&input.agent_id) {
                    return Err(defect("Invalid payload: agentId"));
                }
                // A saved instance still runs this agent, so its binary stays (TS parity).
                if agent_is_referenced(&settings(&ctx).await?, &input.agent_id) {
                    return Ok(json!({ "agentId": input.agent_id, "removed": false }));
                }
                let agent_root = t3_home(&ctx).join("tools").join(&input.agent_id);
                blocking(move || {
                    let removed = remove_managed_binaries(&agent_root).map_err(|error| {
                        acp_error(
                            "install_failed",
                            &format!("Could not remove the managed binary of {}: {error}", input.agent_id),
                        )
                    })?;
                    Ok::<_, RpcFailure>(json!({ "agentId": input.agent_id, "removed": removed }))
                })
                .await?
            }
        })
        .typed_unary("server.acceptAcpRegistryUrlAuth", move |_context, input: UrlAuthInput| {
            let hub = Arc::clone(&accept);
            async move {
                non_blank_field(Some(&input.elicitation_id), "elicitationId", 256)?;
                if !is_instance_id(&input.instance_id) {
                    return Err(defect("Invalid payload: instanceId"));
                }
                Ok(json!({ "accepted": hub.take_acp_url_auth(&input.instance_id, &input.elicitation_id) }))
            }
        })
        .typed_unary("server.listAcpRegistrySessions", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&list);
            async move { list_sessions(&ctx, input).await }
        })
        .typed_unary("server.importAcpRegistrySession", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&import);
            async move { import_session(&ctx, input).await }
        })
        .typed_unary("server.deleteAcpRegistrySession", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&delete);
            async move { delete_session(&ctx, input).await }
        })
        .typed_unary("server.listAcpRegistryProviders", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&list_providers);
            async move { providers_call(&ctx, input, "providers/list").await }
        })
        .typed_unary("server.setAcpRegistryProvider", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&set_provider);
            async move { providers_call(&ctx, input, "providers/set").await }
        })
        .typed_unary("server.disableAcpRegistryProvider", move |_context, input: AcpProjectInput| {
            let ctx = Arc::clone(&disable_provider);
            async move { providers_call(&ctx, input, "providers/disable").await }
        })
        .typed_unary("server.logoutAcpRegistry", move |_context, input: InstanceInput| {
            let (ctx, hub) = (Arc::clone(&logout.0), Arc::clone(&logout.1));
            async move { logout_agent(&ctx, &hub, &input.instance_id).await }
        })
}

// ── Server self-update ───────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelfUpdateInput {
    target_version: String,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: only a service-managed host compares migrations before switching tracks.
    target_database_migration: Option<i64>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `target_database_migration`.
    stage_only: Option<bool>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitDesktopUpdateInput {
    request_id: String,
}

fn update_error(reason: &str) -> RpcFailure {
    tagged_fail("ServerSelfUpdateError", json!({ "reason": reason }))
}

/// `ServerSelfUpdate.update`'s refusals for a host it cannot update itself.
fn self_update(ctx: &ServerContext, input: &SelfUpdateInput) -> Result<Value, RpcFailure> {
    let target = t3_contracts::js::js_trim(&input.target_version);
    if target.is_empty() {
        return Err(defect("Invalid payload: targetVersion must not be empty"));
    }
    if input
        .channel
        .as_deref()
        .is_some_and(|channel| !matches!(channel, "latest" | "nightly" | "stable"))
    {
        return Err(defect("Invalid payload: channel"));
    }
    if ctx.desktop_readiness_secret.is_some() {
        return Err(update_error(
            "This server is managed by the T3 Code desktop app on its machine; update the desktop app to update it.",
        ));
    }
    if std::env::var_os("T3_SERVICE_LAUNCHER_PROTOCOL").is_none() {
        return Err(update_error(
            "Remote updates require the T3 Code background service. Run `t3 service install` on the server machine.",
        ));
    }
    let exact = target.split('.').count() >= 3
        && target
            .split(['.', '-'])
            .take(3)
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if !exact {
        return Err(update_error(&format!(
            "'{target}' is not an exact t3 version."
        )));
    }
    Err(update_error(&format!(
        "Could not prepare t3@{target} while downloading."
    )))
}

fn register_updates(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let update = Arc::clone(ctx);
    let progress = Arc::clone(ctx);
    let commit = Arc::clone(ctx);
    router
        .typed_unary(
            "server.updateServer",
            move |_context, input: SelfUpdateInput| {
                let ctx = Arc::clone(&update);
                async move { self_update(&ctx, &input) }
            },
        )
        .typed_stream(
            "server.updateServerWithProgress",
            move |_context, input: SelfUpdateInput| {
                let ctx = Arc::clone(&progress);
                futures_util::stream::once(async move { self_update(&ctx, &input) }).flat_map(
                    |result| {
                        let events: Vec<Result<Value, RpcFailure>> = match result {
                            Ok(result) => vec![Ok(json!({ "type": "complete", "result": result }))],
                            Err(failure) => vec![Err(failure)],
                        };
                        futures_util::stream::iter(events)
                    },
                )
            },
        )
        .typed_unary(
            "server.commitDesktopUpdate",
            move |_context, input: CommitDesktopUpdateInput| {
                let ctx = Arc::clone(&commit);
                async move {
                    non_blank_field(Some(&input.request_id), "requestId", 256)?;
                    let _ = &ctx;
                    Err::<Value, _>(update_error(
                        "This server cannot commit a desktop app update.",
                    ))
                }
            },
        )
}

/// Registers every module method.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>, hub: &Arc<Wave4eHub>) -> RpcRouter {
    let router = register_provider_setup(router, ctx, hub);
    let router = register_provider_requests(router, ctx);
    let router = register_acp_registry(router, ctx, hub);
    let _ = iso_now;
    register_updates(router, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_rank_follows_the_ts_tiers() {
        let agent = json!({ "id": "devin", "name": "Devin Agent", "description": "Writes code", "authors": ["Cognition"] });
        assert_eq!(search_rank(&agent, ""), Some(100));
        assert_eq!(search_rank(&agent, "devin"), Some(0));
        assert_eq!(search_rank(&agent, "dev"), Some(10));
        assert_eq!(search_rank(&agent, "agent"), Some(20));
        assert_eq!(search_rank(&agent, "cognition"), Some(40));
        assert_eq!(search_rank(&agent, "code"), Some(50));
        assert_eq!(search_rank(&agent, "zzz"), None);
    }

    #[test]
    fn agent_ids_refuse_traversal() {
        assert!(is_agent_id("claude-acp"));
        for bad in ["../x", "A", "-x", "", "a/b", ".hidden"] {
            assert!(!is_agent_id(bad), "case {bad}");
        }
    }

    #[test]
    fn versions_parse_from_cli_output() {
        assert_eq!(
            parse_version("codex-cli 0.46.0\n").as_deref(),
            Some("0.46.0")
        );
        assert_eq!(parse_version("v1.2.3").as_deref(), Some("1.2.3"));
        assert_eq!(parse_version("no version"), None);
    }
}
