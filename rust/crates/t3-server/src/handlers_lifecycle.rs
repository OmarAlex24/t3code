//! The boot-time methods every web client calls before it renders: `subscribeServerLifecycle`
//! (`serverRuntimeStartup.ts` publishes `welcome` then `ready`), `subscribeDeviceState` (this port
//! has no device hub, so the service reports itself disabled) and `server.reportClientActivity`
//! (decoded as `ClientActivityReportInput` and accepted; this port schedules no background work
//! by client presence).

use std::sync::Arc;

use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::{ServerContext, now_iso, rpc_defect};

/// `DEVICE_HUB_ROUTE_PREFIX` in `DeviceService.ts`.
const DEVICE_HUB_BASE_PATH: &str = "/api/device-hub";

/// An empty `{}` payload, as the contract declares for both subscriptions.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyPayload {}

/// `ClientActivityReportInput`: the shape a `server.reportClientActivity` payload must decode as.
/// Like the Effect schema, unknown keys are ignored rather than rejected.
// the port decodes the report and discards it, so no field is read
#[allow(dead_code)]
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientActivityReport {
    environment_id: Option<String>,
    client_id: String,
    client_kind: ClientKind,
    visible: bool,
    focused: bool,
    recently_interacted: bool,
    app_state: Option<ReportedAppState>,
    low_power_mode: Option<BackgroundBooleanState>,
    scopes: Vec<BackgroundScope>,
    ttl_ms: Option<f64>,
    observed_at: DateTimeUtc,
}

/// `ClientKind` in `background.ts`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ClientKind {
    Web,
    DesktopRenderer,
    Mobile,
    Unknown,
}

/// The `appState` literal union of `ClientActivityReportInput`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReportedAppState {
    Active,
    Inactive,
    Background,
    Unknown,
}

/// `BackgroundBooleanState` in `background.ts`: a tri-state spelled as strings.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum BackgroundBooleanState {
    True,
    False,
    Unknown,
}

/// `BackgroundScope` in `background.ts`: one background work scope, tagged by `type`.
#[derive(Debug, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[allow(dead_code)] // the port decodes the scopes and discards them
enum BackgroundScope {
    ServerConfig,
    ProviderStatus {
        #[serde(rename = "instanceId")]
        instance_id: Option<String>,
    },
    VcsStatus {
        cwd: String,
    },
    GitRefs {
        cwd: String,
    },
    Diagnostics,
    Thread {
        #[serde(rename = "threadId")]
        thread_id: String,
    },
}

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
            |_context, _payload: ClientActivityReport| async move {
                Ok::<_, RpcFailure>(Value::Null)
            },
        )
}

#[cfg(test)]
mod tests {
    // reason: these tests drive the registered handlers against a fresh database.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use serde_json::{Value, json};

    use crate::test_support::{call, request_context, test_context};

    /// The `ClientActivityReportInput` the contract accepts.
    fn valid_report() -> Value {
        json!({
            "environmentId": "env-1",
            "clientId": "client-1",
            "clientKind": "desktop-renderer",
            "visible": true,
            "focused": false,
            "recentlyInteracted": true,
            "appState": "active",
            "lowPowerMode": "false",
            "scopes": [
              { "type": "thread", "threadId": "thread-1" },
              { "type": "server-config" },
            ],
            "ttlMs": 30_000,
            "observedAt": "2026-01-02T03:04:05.678Z",
        })
    }

    /// `valid_report` with one field replaced.
    fn report_with(field: &str, value: Value) -> Value {
        let mut payload = valid_report();
        payload.as_object_mut().expect("object")[field] = value;
        payload
    }

    #[tokio::test]
    async fn a_valid_client_activity_report_answers_null() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        assert!(
            router
                .validate("server.reportClientActivity", &valid_report())
                .is_ok(),
            "case the contract payload decodes: {}",
            router
                .validate("server.reportClientActivity", &valid_report())
                .expect_err("decode the payload")
        );
        let answer = call(&router, "server.reportClientActivity", valid_report())
            .await
            .expect("a valid report is accepted");
        assert_eq!(answer, Value::Null, "case a valid report answers null");
        let missing = call(
            &router,
            "server.reportClientActivity",
            json!({ "clientId": "client-1" }),
        )
        .await
        .expect_err("a report missing required fields is rejected");
        assert!(
            matches!(missing, t3_rpc::server::RpcFailure::Die(_)),
            "case the rejection fails closed, got {missing:?}"
        );
    }

    #[tokio::test]
    async fn a_non_object_client_activity_report_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let handler = match router.get("server.reportClientActivity").expect("handler") {
            t3_rpc::server::RpcHandler::Unary(handler) => handler,
            t3_rpc::server::RpcHandler::Stream(_) => panic!("the report is not a stream"),
        };
        let mut checked = 0;
        for raw in [json!("not-an-object"), json!(42), json!([]), Value::Null] {
            let payload = raw.clone();
            let reason = router
                .validate("server.reportClientActivity", &payload)
                .expect_err(&format!("case {payload} is rejected"));
            assert!(
                reason.contains("server.reportClientActivity"),
                "case the failure names the method, got {reason}"
            );
            let failure = handler(request_context(payload))
                .await
                .expect_err("the handler never runs for a bad payload");
            assert!(
                matches!(failure, t3_rpc::server::RpcFailure::Die(_)),
                "case {raw} fails closed as a Die, got {failure:?}"
            );
            checked += 1;
        }
        assert_eq!(checked, 4, "case every non-object payload was checked");
    }

    #[tokio::test]
    async fn an_invalid_client_activity_schema_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let cases = [
            (
                "an unknown clientKind",
                report_with("clientKind", json!("toaster")),
            ),
            (
                "an unknown appState",
                report_with("appState", json!("sleeping")),
            ),
            (
                "an unknown lowPowerMode",
                report_with("lowPowerMode", json!("maybe")),
            ),
            (
                "a non-boolean visible",
                report_with("visible", json!("yes")),
            ),
            ("an untagged scope", report_with("scopes", json!([{}]))),
            (
                "a scope missing its cwd",
                report_with("scopes", json!([{ "type": "vcs-status" }])),
            ),
            ("a non-numeric ttlMs", report_with("ttlMs", json!("30000"))),
            (
                "an invalid observedAt",
                report_with("observedAt", json!("not a date")),
            ),
        ];
        let mut checked = 0;
        for (name, payload) in cases {
            assert!(
                router
                    .validate("server.reportClientActivity", &payload)
                    .is_err(),
                "case {name} is rejected: {payload}"
            );
            checked += 1;
        }
        assert_eq!(checked, 8, "case every schema violation was checked");
    }
}
