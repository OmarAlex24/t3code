//! The boot-time methods every web client calls before it renders: `subscribeServerLifecycle`
//! (`serverRuntimeStartup.ts` publishes `welcome` then `ready`), `subscribeDeviceState` (this port
//! has no device hub, so the service reports itself disabled) and `server.reportClientActivity`
//! (accepted; this port schedules no background work by client presence).

use std::sync::Arc;

use serde_json::{Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::{ServerContext, now_iso, rpc_defect};

/// `DEVICE_HUB_ROUTE_PREFIX` in `DeviceService.ts`.
const DEVICE_HUB_BASE_PATH: &str = "/api/device-hub";

/// An empty `{}` payload, as the contract declares for both subscriptions.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyPayload {}

/// The `welcome` and `ready` events TS publishes once startup finishes, sequences 1 and 2.
fn lifecycle_events(ctx: &ServerContext, ready_at: &str) -> Result<Vec<Value>, RpcFailure> {
    let environment = serde_json::to_value(ctx.descriptor())
        .map_err(|error| rpc_defect(&crate::handlers::ServerError::from(error)))?;
    let cwd =
        std::env::current_dir().map_or_else(|_| "/".to_owned(), |path| path.display().to_string());
    let project_name = cwd
        .split(['/', '\\'])
        .rfind(|segment| !segment.is_empty())
        .unwrap_or("project")
        .to_owned();
    Ok(vec![
        json!({
            "version": 1,
            "sequence": 1,
            "type": "welcome",
            "payload": { "environment": environment, "cwd": cwd, "projectName": project_name },
        }),
        json!({
            "version": 1,
            "sequence": 2,
            "type": "ready",
            "payload": { "at": ready_at, "environment": environment },
        }),
    ])
}

/// The `DeviceServiceState` wire value of a server without a device hub.
fn disabled_device_state() -> Value {
    json!({
        "hostStatus": "disabled",
        "hostStatuses": {},
        "devices": [],
        "sessions": [],
        "onboardingCompleted": false,
        "agentAccessEnabled": false,
        "hubBasePath": DEVICE_HUB_BASE_PATH,
        "revision": 0,
        "hosts": [],
    })
}

/// Adds this module's methods to `router`; the `ready` instant is the registration time.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let ready_at = now_iso().unwrap_or_default();
    let lifecycle_ctx = Arc::clone(ctx);
    router
        .typed_stream(
            "subscribeServerLifecycle",
            move |_context, _payload: EmptyPayload| {
                let events = lifecycle_events(&lifecycle_ctx, &ready_at);
                let initial = match events {
                    Ok(events) => events.into_iter().map(Ok).collect::<Vec<_>>(),
                    Err(failure) => vec![Err(failure)],
                };
                futures_util::StreamExt::chain(
                    futures_util::stream::iter(initial),
                    futures_util::stream::pending(),
                )
            },
        )
        .typed_stream(
            "subscribeDeviceState",
            |_context, _payload: EmptyPayload| {
                futures_util::StreamExt::chain(
                    futures_util::stream::once(async {
                        Ok::<_, RpcFailure>(disabled_device_state())
                    }),
                    futures_util::stream::pending(),
                )
            },
        )
        .typed_unary(
            "server.reportClientActivity",
            |_context, _payload: Value| async move { Ok::<_, RpcFailure>(Value::Null) },
        )
}
