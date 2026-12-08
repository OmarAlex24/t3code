//! `device.*` RPCs: the device-service state and strict input validation (Wave 4D).
//!
//! This server runs no device hub, so it lists the local host with its platforms and answers
//! every device operation with the contract's own `DeviceError` members.

#![allow(clippy::unused_async)]

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::ServerContext;

pub const DEVICE_LIST: &str = "device.list";
pub const DEVICE_DETAIL: &str = "device.detail";
pub const DEVICE_OPEN: &str = "device.open";
pub const DEVICE_CLOSE: &str = "device.close";
pub const DEVICE_ACTION: &str = "device.action";
pub const DEVICE_CONFIGURE: &str = "device.configure";
pub const DEVICE_SHUTDOWN: &str = "device.shutdown";
pub const DEVICE_TEST_HOST: &str = "device.testHost";
pub const DEVICE_EAS_ACCOUNT: &str = "device.easAccount";
pub const DEVICE_SIMLOCK_IDENTITY: &str = "device.simlockIdentity";

const LOCAL_HOST_ID: &str = "local";
const LOCAL_HOST_LABEL: &str = "This machine";
const PLATFORMS: [&str; 2] = ["ios", "android"];
/// The `type` literals of TS `DeviceActionInput`.
const ACTION_TYPES: [&str; 14] = [
    "setAppearance",
    "setTextSize",
    "setToggle",
    "setLiquidGlass",
    "setColorFilter",
    "setOrientation",
    "setLocation",
    "clearLocation",
    "setPermission",
    "openUrl",
    "launchApp",
    "terminateApp",
    "shake",
    "sendPush",
];

#[derive(Debug)]
pub struct DeviceState {
    inner: Mutex<DeviceInner>,
}

#[derive(Debug)]
struct DeviceInner {
    revision: u64,
    enabled: bool,
    agent_access_enabled: bool,
    onboarding_completed: bool,
    sessions: Vec<Value>,
}

impl Default for DeviceState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(DeviceInner {
                revision: 0,
                enabled: false,
                agent_access_enabled: false,
                onboarding_completed: false,
                sessions: Vec::new(),
            }),
        }
    }
}

fn defect(message: impl Into<String>) -> RpcFailure {
    RpcFailure::Die(Value::String(message.into()))
}

fn fail(tag: &str, fields: Map<String, Value>) -> RpcFailure {
    let mut error = fields;
    error.insert("_tag".to_owned(), json!(tag));
    RpcFailure::Fail(Value::Object(error))
}

fn object(input: &Value) -> Result<&Map<String, Value>, RpcFailure> {
    input
        .as_object()
        .ok_or_else(|| defect("device input must be a JSON object"))
}

/// A trimmed, non-empty id that can never read as a command-line flag, a shell word or a path:
/// no leading `-`, whitespace, quotes, parentheses, separators or shell metacharacters.
fn clean_id_value(value: &str, key: &str, max: usize) -> Result<String, RpcFailure> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().count() > max
        || value.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(
                    character,
                    '/' | '\\' | ';' | '&' | '|' | '$' | '`' | '<' | '>' | '\'' | '"' | '(' | ')'
                )
        })
    {
        return Err(defect(format!("device input has an invalid {key}")));
    }
    Ok(value.to_owned())
}

/// TS `Schema.optional` fields: the JSON codec encodes an explicit `undefined` as `null`, which
/// TS decodes as absent, so `null` is absent here too.
fn string_field<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, RpcFailure> {
    match object(input)?.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(defect(format!("device input has an invalid {key}"))),
    }
}

fn clean_id(input: &Value, key: &str, max: usize) -> Result<String, RpcFailure> {
    let value = string_field(input, key)?
        .ok_or_else(|| defect(format!("device input requires a string {key}")))?;
    clean_id_value(value, key, max)
}

fn optional_id(input: &Value, key: &str, max: usize) -> Result<Option<String>, RpcFailure> {
    string_field(input, key)?
        .map(|value| clean_id_value(value, key, max))
        .transpose()
}

/// TS `ConfiguredDeviceHostId`: `^[a-zA-Z0-9][a-zA-Z0-9_-]*$`, at most 128 characters.
fn is_configured_host_id(id: &str) -> bool {
    id.len() <= 128
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// An optional `hostId`: absent means this machine; present, `local` or a configured host id.
fn host_id(input: &Value) -> Result<String, RpcFailure> {
    match string_field(input, "hostId")? {
        None => Ok(LOCAL_HOST_ID.to_owned()),
        Some(id) if id == LOCAL_HOST_ID || is_configured_host_id(id) => Ok(id.to_owned()),
        Some(_) => Err(defect("device input has an invalid hostId")),
    }
}

fn optional_bool(input: &Value, key: &str) -> Result<Option<bool>, RpcFailure> {
    match object(input)?.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(defect(format!("device input has an invalid {key}"))),
    }
}

fn platform_field(input: &Value) -> Result<String, RpcFailure> {
    string_field(input, "platform")?
        .filter(|platform| PLATFORMS.contains(platform))
        .map(str::to_owned)
        .ok_or_else(|| defect("device input requires platform ios or android"))
}

fn host_unavailable(host_id: &str, host_label: &str, reason: &str) -> RpcFailure {
    let mut fields = Map::new();
    fields.insert("hostId".to_owned(), json!(host_id));
    fields.insert("hostLabel".to_owned(), json!(host_label));
    fields.insert("reason".to_owned(), json!(reason));
    fail("DeviceHostUnavailableError", fields)
}

fn unknown_host(host_id: &str) -> RpcFailure {
    let mut fields = Map::new();
    fields.insert("hostId".to_owned(), json!(host_id));
    fields.insert(
        "reason".to_owned(),
        json!("This device host is not configured on this server."),
    );
    fail("DeviceHostUnavailableError", fields)
}

fn device_not_found(host_id: &str, device_id: &str) -> RpcFailure {
    let mut fields = Map::new();
    fields.insert("hostId".to_owned(), json!(host_id));
    fields.insert("deviceId".to_owned(), json!(device_id));
    fail("DeviceNotFoundError", fields)
}

fn platform(kind: &str, available: bool, reason: Option<&str>) -> Value {
    let mut value = Map::new();
    value.insert("platform".to_owned(), json!(kind));
    value.insert("available".to_owned(), json!(available));
    if let Some(reason) = reason {
        value.insert("reason".to_owned(), json!(reason));
    }
    Value::Object(value)
}

/// TS `DeviceHostSummary` for this machine; `tools` is optional and omitted, since this server
/// inspects no hub or agent versions.
fn local_host() -> Value {
    let android_available = std::env::var_os("ANDROID_HOME").is_some()
        || std::env::var_os("ANDROID_SDK_ROOT").is_some();
    json!({
        "id": LOCAL_HOST_ID,
        "label": LOCAL_HOST_LABEL,
        "platforms": [
            platform("ios", cfg!(target_os = "macos"), (!cfg!(target_os = "macos")).then_some("iOS Simulators need macOS with Xcode.")),
            platform("android", android_available, (!android_available).then_some("Android SDK was not found.")),
        ],
        "hubInstalled": false,
        "agentDeviceInstalled": false,
        "kind": "local",
    })
}

/// TS `DeviceServiceState` on the wire.
fn state_value(inner: &DeviceInner) -> Value {
    let host_status = if inner.enabled { "idle" } else { "disabled" };
    json!({
        "supportsHostRetry": true,
        "supportsToolUpdate": false,
        "supportsToolInspection": false,
        "supportsEasHosts": false,
        "supportsSimlockHosts": false,
        "hostStatus": host_status,
        "hostStatuses": {},
        "devices": [],
        "sessions": inner.sessions,
        "onboardingCompleted": inner.onboarding_completed,
        "agentAccessEnabled": inner.agent_access_enabled,
        "hubBasePath": "/api/device/hub",
        "revision": inner.revision,
        "hosts": [local_host()],
    })
}

fn lock(ctx: &ServerContext) -> Result<std::sync::MutexGuard<'_, DeviceInner>, RpcFailure> {
    ctx.device_state
        .inner
        .lock()
        .map_err(|_| defect("device state poisoned"))
}

/// Every device operation runs on a known host with device support on.
fn require_host(ctx: &ServerContext, host: &str) -> Result<(), RpcFailure> {
    if host != LOCAL_HOST_ID {
        return Err(unknown_host(host));
    }
    if !lock(ctx)?.enabled {
        return Err(host_unavailable(
            host,
            LOCAL_HOST_LABEL,
            "Device support is off. Enable it in the Device panel before installing or starting device tools.",
        ));
    }
    Ok(())
}

/// TS `DeviceListInput`.
async fn list(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let update_tool = string_field(&input, "updateTool")?;
    if update_tool.is_some_and(|tool| tool != "hub" && tool != "agent") {
        return Err(defect("device.list updateTool must be hub or agent"));
    }
    optional_bool(&input, "inspectOnly")?;
    if let Some(retry) = string_field(&input, "retryHostId")? {
        clean_id_value(retry, "retryHostId", 128)?;
    }
    if update_tool.is_some() {
        return Err(host_unavailable(
            LOCAL_HOST_ID,
            LOCAL_HOST_LABEL,
            "Tool installation is unavailable in this device service.",
        ));
    }
    Ok(state_value(&*lock(&ctx)?))
}

/// TS `DeviceConfigureInput`: every switch optional; answers the new `DeviceServiceState`.
async fn configure(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let enabled = optional_bool(&input, "enabled")?;
    let agent_access_enabled = optional_bool(&input, "agentAccessEnabled")?;
    let onboarding_completed = optional_bool(&input, "onboardingCompleted")?;
    let mut inner = lock(&ctx)?;
    if let Some(enabled) = enabled {
        inner.enabled = enabled;
    }
    if let Some(agent) = agent_access_enabled {
        inner.agent_access_enabled = agent;
    }
    if let Some(completed) = onboarding_completed {
        inner.onboarding_completed = completed;
    }
    inner.revision = inner.revision.saturating_add(1);
    Ok(state_value(&inner))
}

/// TS `DeviceDetailInput`: `{ hostId?, deviceId }`.
fn device_target(input: &Value) -> Result<(String, String), RpcFailure> {
    Ok((host_id(input)?, clean_id(input, "deviceId", 256)?))
}

async fn detail(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = device_target(&input)?;
    require_host(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

/// TS `DeviceOpenInput`: `{ threadId, hostId?, deviceId, platform, boot? }`.
async fn open(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    clean_id(&input, "threadId", 256)?;
    let (host, device) = device_target(&input)?;
    platform_field(&input)?;
    optional_bool(&input, "boot")?;
    require_host(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

/// TS `DeviceCloseInput`: `{ hostId?, threadId, deviceId?, shutdown? }`; without a device it
/// closes every session the thread holds.
async fn close(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let thread = clean_id(&input, "threadId", 256)?;
    let host = host_id(&input)?;
    let device = optional_id(&input, "deviceId", 256)?;
    optional_bool(&input, "shutdown")?;
    let mut inner = lock(&ctx)?;
    let before = inner.sessions.len();
    inner.sessions.retain(|session| {
        let field = |key: &str| session.get(key).and_then(Value::as_str);
        let matches = field("threadId") == Some(thread.as_str())
            && field("hostId") == Some(host.as_str())
            && device
                .as_deref()
                .is_none_or(|device| field("deviceId") == Some(device));
        !matches
    });
    if inner.sessions.len() != before {
        inner.revision = inner.revision.saturating_add(1);
    }
    Ok(Value::Null)
}

/// TS `DeviceShutdownInput`: `{ hostId?, deviceId, platform }`.
async fn shutdown(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = device_target(&input)?;
    platform_field(&input)?;
    require_host(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

/// TS `DeviceActionInput`: a device target plus one of the action `type`s.
async fn action(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = device_target(&input)?;
    if !string_field(&input, "type")?.is_some_and(|kind| ACTION_TYPES.contains(&kind)) {
        return Err(defect("device.action requires a known action type"));
    }
    require_host(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

fn trimmed_non_empty(input: &Value, key: &str) -> Result<String, RpcFailure> {
    let value = string_field(input, key)?
        .ok_or_else(|| defect(format!("device.testHost requires {key}")))?;
    if value.is_empty() || value.trim() != value {
        return Err(defect(format!("device.testHost has an invalid {key}")));
    }
    Ok(value.to_owned())
}

/// TS `SshDeviceHostConfig`, then a `DeviceHostSummary` for it. This server cannot reach a host
/// over SSH yet, so both platforms answer unavailable with the reason.
async fn test_host(input: Value) -> Result<Value, RpcFailure> {
    if string_field(&input, "kind")?.is_some_and(|kind| kind != "ssh") {
        return Err(defect("device.testHost kind must be ssh"));
    }
    let id = trimmed_non_empty(&input, "id")?;
    if id == LOCAL_HOST_ID || !is_configured_host_id(&id) {
        return Err(defect("device.testHost id is invalid or reserved"));
    }
    let label = trimmed_non_empty(&input, "label")?;
    let target = trimmed_non_empty(&input, "target")?;
    if target.starts_with('-') || target.chars().any(char::is_whitespace) {
        return Err(defect("device.testHost target is invalid"));
    }
    if string_field(&input, "identityFile")?.is_some() {
        trimmed_non_empty(&input, "identityFile")?;
    }
    if let Some(port) = object(&input)?.get("port")
        && !port
            .as_i64()
            .is_some_and(|port| (1..=65_535).contains(&port))
    {
        return Err(defect("device.testHost port is invalid"));
    }
    let reason = "SSH device hosts are not supported by this server yet.";
    Ok(json!({
        "id": id,
        "label": label,
        "platforms": [platform("ios", false, Some(reason)), platform("android", false, Some(reason))],
        "hubInstalled": false,
        "agentDeviceInstalled": false,
        "kind": "ssh",
    }))
}

/// TS `DeviceEasAccountInput` / `DeviceSimlockIdentityInput`, answered with the method's own
/// error tag; `reason` is the message the client shows.
fn account_unavailable(input: &Value, tag: &str, keys: &[&str]) -> Result<Value, RpcFailure> {
    object(input)?;
    if let Some(host) = string_field(input, "hostId")? {
        clean_id_value(host, "hostId", 128)?;
    }
    for key in keys {
        match object(input)?.get(*key) {
            None | Some(Value::Null | Value::String(_) | Value::Object(_)) => {}
            Some(_) => return Err(defect(format!("device input has an invalid {key}"))),
        }
    }
    let mut fields = Map::new();
    fields.insert(
        "reason".to_owned(),
        json!("This server does not support EAS or Simlock device hosts yet."),
    );
    Err(fail(tag, fields))
}

/// Adds the ten `device.*` methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let list_ctx = Arc::clone(ctx);
    let detail_ctx = Arc::clone(ctx);
    let open_ctx = Arc::clone(ctx);
    let close_ctx = Arc::clone(ctx);
    let action_ctx = Arc::clone(ctx);
    let configure_ctx = Arc::clone(ctx);
    let shutdown_ctx = Arc::clone(ctx);
    router
        .typed_unary(DEVICE_LIST, move |_context, input: Value| {
            list(Arc::clone(&list_ctx), input)
        })
        .typed_unary(DEVICE_DETAIL, move |_context, input: Value| {
            detail(Arc::clone(&detail_ctx), input)
        })
        .typed_unary(DEVICE_OPEN, move |_context, input: Value| {
            open(Arc::clone(&open_ctx), input)
        })
        .typed_unary(DEVICE_CLOSE, move |_context, input: Value| {
            close(Arc::clone(&close_ctx), input)
        })
        .typed_unary(DEVICE_ACTION, move |_context, input: Value| {
            action(Arc::clone(&action_ctx), input)
        })
        .typed_unary(DEVICE_CONFIGURE, move |_context, input: Value| {
            configure(Arc::clone(&configure_ctx), input)
        })
        .typed_unary(DEVICE_SHUTDOWN, move |_context, input: Value| {
            shutdown(Arc::clone(&shutdown_ctx), input)
        })
        .typed_unary(DEVICE_TEST_HOST, move |_context, input: Value| async move {
            test_host(input).await
        })
        .typed_unary(
            DEVICE_EAS_ACCOUNT,
            move |_context, input: Value| async move {
                account_unavailable(&input, "DeviceEasAccountError", &["accessToken"])
            },
        )
        .typed_unary(
            DEVICE_SIMLOCK_IDENTITY,
            move |_context, input: Value| async move {
                account_unavailable(
                    &input,
                    "DeviceSimlockIdentityError",
                    &["gatewayUrl", "agentToken"],
                )
            },
        )
}
