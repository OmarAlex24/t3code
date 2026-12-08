//! `device.*` RPCs: the device-service state and strict input validation (Wave 4D).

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

fn clean_id(input: &Value, key: &str, max: usize) -> Result<String, RpcFailure> {
    let value = object(input)?
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| defect(format!("device input requires a string {key}")))?;
    if value.is_empty()
        || value.chars().count() > max
        || value.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | '\0' | ';' | '&' | '|' | '$' | '`' | '<' | '>'
                )
        })
    {
        return Err(defect(format!("device input has an invalid {key}")));
    }
    Ok(value.to_owned())
}

fn host_unavailable(host_id: &str, reason: &str) -> RpcFailure {
    let mut fields = Map::new();
    fields.insert("hostId".to_owned(), json!(host_id));
    fields.insert("hostLabel".to_owned(), json!("This machine"));
    fields.insert("reason".to_owned(), json!(reason));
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

fn local_host() -> Value {
    let android_available = std::env::var_os("ANDROID_HOME").is_some()
        || std::env::var_os("ANDROID_SDK_ROOT").is_some();
    json!({
        "id": "local",
        "label": "This machine",
        "kind": "local",
        "platforms": [
            platform("ios", cfg!(target_os = "macos"), (!cfg!(target_os = "macos")).then_some("iOS Simulators need macOS with Xcode.")),
            platform("android", android_available, (!android_available).then_some("Android SDK was not found.")),
        ],
        "tooling": [],
        "hubInstalled": false,
        "agentDeviceInstalled": false,
    })
}

fn state_value(inner: &DeviceInner) -> Value {
    let host_status = if inner.enabled { "idle" } else { "disabled" };
    json!({
        "supportsHostRetry": true,
        "supportsToolUpdate": false,
        "supportsToolInspection": true,
        "supportsEasHosts": true,
        "supportsSimlockHosts": true,
        "hosts": [local_host()],
        "hostStatus": host_status,
        "hostStatuses": {},
        "devices": [],
        "sessions": inner.sessions,
        "onboardingCompleted": inner.onboarding_completed,
        "agentAccessEnabled": inner.agent_access_enabled,
        "hubBasePath": "/api/device/hub",
        "revision": inner.revision,
    })
}

fn lock(ctx: &ServerContext) -> Result<std::sync::MutexGuard<'_, DeviceInner>, RpcFailure> {
    ctx.device_state
        .inner
        .lock()
        .map_err(|_| defect("device state poisoned"))
}

fn host_id(input: &Value) -> Result<String, RpcFailure> {
    match object(input)?.get("hostId") {
        None | Some(Value::Null) => Ok("local".to_owned()),
        Some(Value::String(_)) => clean_id(input, "hostId", 128),
        _ => Err(defect("device input has an invalid hostId")),
    }
}

async fn list(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    if input.get("updateTool").is_some() {
        let mut fields = Map::new();
        fields.insert(
            "cause".to_owned(),
            json!({"message":"Tool installation is unavailable in this device service."}),
        );
        return Err(fail("DeviceToolUpdateError", fields));
    }
    let inner = lock(&ctx)?;
    Ok(state_value(&inner))
}

async fn configure(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let enabled = object(&input)?
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| defect("configure requires a boolean enabled"))?;
    let mut inner = lock(&ctx)?;
    inner.enabled = enabled;
    if input.get("completeOnboarding").and_then(Value::as_bool) == Some(true) {
        inner.onboarding_completed = true;
    }
    if let Some(agent) = input.get("agentAccessEnabled").and_then(Value::as_bool) {
        inner.agent_access_enabled = agent;
    }
    inner.revision = inner.revision.saturating_add(1);
    Ok(Value::Null)
}

fn lookup_device(input: &Value) -> Result<(String, String), RpcFailure> {
    Ok((host_id(input)?, clean_id(input, "deviceId", 256)?))
}

fn require_enabled(ctx: &ServerContext, host: &str) -> Result<(), RpcFailure> {
    if !lock(ctx)?.enabled {
        return Err(host_unavailable(
            host,
            "Device support is off. Enable it in the Device panel before installing or starting device tools.",
        ));
    }
    Ok(())
}

async fn detail(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = lookup_device(&input)?;
    require_enabled(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

async fn open(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = lookup_device(&input)?;
    require_enabled(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

async fn close(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = lookup_device(&input)?;
    let mut inner = lock(&ctx)?;
    inner.sessions.retain(|session| {
        !(session.get("hostId").and_then(Value::as_str) == Some(host.as_str())
            && session.get("deviceId").and_then(Value::as_str) == Some(device.as_str()))
    });
    Ok(Value::Null)
}

async fn action(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let (host, device) = lookup_device(&input)?;
    require_enabled(&ctx, &host)?;
    Err(device_not_found(&host, &device))
}

async fn test_host(input: Value) -> Result<Value, RpcFailure> {
    let host = host_id(&input)?;
    if host != "local" {
        return Err(host_unavailable(&host, "Unknown host."));
    }
    Ok(json!({ "hostId": host, "label": "This machine" }))
}

fn capability_unavailable(operation: &str) -> RpcFailure {
    let mut fields = Map::new();
    fields.insert("operation".to_owned(), json!(operation));
    fields.insert("reason".to_owned(), json!("unavailable"));
    fields.insert(
        "cause".to_owned(),
        json!({"message":"This operation is unavailable in this device service."}),
    );
    fail("DeviceOperationError", fields)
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
        .typed_unary(DEVICE_SHUTDOWN, move |_context, input: Value| async move {
            let host = host_id(&input)?;
            Err::<Value, RpcFailure>(host_unavailable(&host, "Device support is off."))
        })
        .typed_unary(DEVICE_TEST_HOST, move |_context, input: Value| async move {
            test_host(input).await
        })
        .typed_unary(
            DEVICE_EAS_ACCOUNT,
            move |_context, input: Value| async move {
                let _ = object(&input)?;
                Err::<Value, RpcFailure>(capability_unavailable("easAccount"))
            },
        )
        .typed_unary(
            DEVICE_SIMLOCK_IDENTITY,
            move |_context, input: Value| async move {
                let _ = object(&input)?;
                Err::<Value, RpcFailure>(capability_unavailable("simlockIdentity"))
            },
        )
}
