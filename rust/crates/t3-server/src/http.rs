//! The core HTTP routes of the `t3-server` binary: the desktop readiness proof, the environment
//! descriptor, the auth session routes and the RPC transport routes (lanes F1-09B and F2-05).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;
use t3_contracts::auth::{
    AuthEnvironmentScope, AuthSessionState, ServerAuthSessionMethod, auth_scope_required_response,
    auth_scope_response,
};
use t3_contracts::{AuthSessionId, TrimmedNonEmptyString, WireString as _};
use t3_rpc::auth::AuthSession;
use t3_rpc::http_types::{
    AuthInvalidCode, AuthInvalidTag, EnvironmentAuthInvalidError, EnvironmentAuthInvalidReason,
    EnvironmentHttpBadRequestError, EnvironmentOperationForbiddenError,
    EnvironmentOperationForbiddenReason, EnvironmentScopeRequiredError, HttpBadRequestTag,
    OperationForbiddenCode, OperationForbiddenTag, ScopeRequiredCode, ScopeRequiredTag,
};
use t3_rpc::ws::RequestAuth;
use t3_shared::crypto::desktop_readiness_proof::{
    DESKTOP_READINESS_CHALLENGE_PARAM, DESKTOP_READINESS_PROOF_PATH, desktop_readiness_proof,
};

use crate::bootstrap::challenge_too_long;
use crate::handlers::ServerContext;

/// The environment descriptor route.
pub const ENVIRONMENT_DESCRIPTOR_PATH: &str = "/.well-known/t3/environment";
/// The largest request body every route accepts.
pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;
/// The `GET /api/auth/session` route.
pub const AUTH_SESSION_PATH: &str = "/api/auth/session";
/// The `POST /api/auth/clients/revoke` route.
pub const AUTH_REVOKE_CLIENT_PATH: &str = "/api/auth/clients/revoke";
/// The `POST /api/auth/clients/revoke-others` route.
pub const AUTH_REVOKE_OTHER_CLIENTS_PATH: &str = "/api/auth/clients/revoke-others";

/// What the HTTP routes share.
#[derive(Clone)]
struct AppState {
    ctx: Arc<ServerContext>,
    /// The auth store and the served RPC methods.
    rpc: t3_rpc::ws::RpcState,
}

/// The `POST /api/auth/clients/revoke` payload: `AuthRevokeClientSessionInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeClientSessionPayload {
    /// The session to revoke, a `TrimmedNonEmptyString` on the wire.
    session_id: AuthSessionId,
}

/// A scope as the wire text, for the `requiredPermission` name an error carries.
fn scope_text(scope: AuthEnvironmentScope) -> Option<String> {
    serde_json::to_value(scope)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(0))
}

/// A fresh 32-hex-character correlation id, like the TS span trace id.
fn trace_id() -> Result<TrimmedNonEmptyString, StatusCode> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    hex.parse::<TrimmedNonEmptyString>()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// The session the request's credential names (TS `authenticateRequest`: cookie from the app's
/// own origin, `Bearer`, fail-closed `DPoP`), verified on the blocking pool.
pub(crate) async fn authenticated(
    auth: &Arc<t3_rpc::auth::AuthStore>,
    headers: HeaderMap,
) -> Result<(Arc<AuthSession>, ServerAuthSessionMethod), Response> {
    let verified = t3_rpc::ws::with_auth_blocking(auth, move |auth| {
        t3_rpc::ws::authenticate_request(auth, &headers, now_ms())
    })
    .await;
    match verified {
        Some(RequestAuth::Authenticated(authenticated)) => {
            Ok((authenticated.session, authenticated.method))
        }
        Some(RequestAuth::Missing) => Err(auth_invalid(
            EnvironmentAuthInvalidReason::MissingCredential,
        )),
        Some(RequestAuth::Invalid | RequestAuth::Dpop) => Err(auth_invalid(
            EnvironmentAuthInvalidReason::InvalidCredential,
        )),
        None => Err(internal_error()),
    }
}

/// JSON routes decode only `application/json` bodies, so a cross-site `text/plain` "simple"
/// request (which needs no CORS preflight) never reaches a handler.
pub(crate) fn require_json(headers: &HeaderMap) -> Result<(), Response> {
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    if media_type.as_deref() == Some("application/json") {
        Ok(())
    } else {
        Err(bad_request("the request body must be application/json"))
    }
}

pub(crate) fn internal_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "").into_response()
}

pub(crate) fn auth_invalid(reason: EnvironmentAuthInvalidReason) -> Response {
    let Ok(trace_id) = trace_id() else {
        return internal_error();
    };
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(EnvironmentAuthInvalidError {
            tag: AuthInvalidTag::Tag,
            code: AuthInvalidCode::AuthInvalid,
            reason,
            dpop_failure_reason: None,
            trace_id,
        }),
    )
        .into_response();
    credential_headers(&mut response);
    response
}

pub(crate) fn bad_request(message: &str) -> Response {
    let mut response = (
        StatusCode::BAD_REQUEST,
        Json(EnvironmentHttpBadRequestError {
            tag: HttpBadRequestTag::Tag,
            message: message.to_owned(),
        }),
    )
        .into_response();
    credential_headers(&mut response);
    response
}

/// TS `failEnvironmentScopeRequired`: the scope a revoke operation needs.
pub(crate) fn scope_required(scope: AuthEnvironmentScope) -> Response {
    let Ok(trace_id) = trace_id() else {
        return internal_error();
    };
    let required = auth_scope_required_response(scope);
    let mut response = (
        StatusCode::FORBIDDEN,
        Json(EnvironmentScopeRequiredError {
            tag: ScopeRequiredTag::Tag,
            code: ScopeRequiredCode::InsufficientScope,
            required_scope: required.required_scope,
            required_permission: scope_text(required.required_permission),
            trace_id,
        }),
    )
        .into_response();
    credential_headers(&mut response);
    response
}

/// TS `failEnvironmentOperationForbidden("current_session_revoke_not_allowed")`.
fn operation_forbidden() -> Response {
    let Ok(trace_id) = trace_id() else {
        return internal_error();
    };
    (
        StatusCode::FORBIDDEN,
        Json(EnvironmentOperationForbiddenError {
            tag: OperationForbiddenTag::Tag,
            code: OperationForbiddenCode::OperationForbidden,
            reason: EnvironmentOperationForbiddenReason::CurrentSessionRevokeNotAllowed,
            trace_id,
        }),
    )
        .into_response()
}

/// A Settings → Labs switch as the saved settings hold it; unreadable settings count as off,
/// like TS `getSettings.pipe(Effect.orElseSucceed(() => false))`.
pub(crate) fn settings_flag(ctx: &ServerContext, key: &str) -> bool {
    crate::handlers_settings::current_settings(ctx)
        .ok()
        .and_then(|settings| settings.get(key).and_then(Value::as_bool))
        .unwrap_or(false)
}

/// The response carries no cacheable credential material, like the TS auth routes.
pub(crate) fn credential_headers(response: &mut Response) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
}

/// `GET /api/auth/session`: the session state of the presented credential.
async fn auth_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let auth = state.ctx.config.auth.clone();
    let Ok((session, method)) = authenticated(&state.rpc.auth, headers).await else {
        let mut response = (
            StatusCode::OK,
            Json(json!({ "authenticated": false, "auth": auth })),
        )
            .into_response();
        credential_headers(&mut response);
        return response;
    };
    serde_json::to_value(AuthSessionState {
        authenticated: true,
        auth,
        scopes: Some(auth_scope_response(&session.scopes).scopes),
        permissions: Some(auth_scope_response(&session.scopes).permissions),
        session_method: Some(method),
        session_id: AuthSessionId::decode(&session.session_id).ok(),
        expires_at: DateTimeUtc::from_epoch_millis(session.expires_at_ms).ok(),
    })
    .map(Json)
    .map_or_else(
        |_| internal_error(),
        |body| {
            let mut response = (StatusCode::OK, body).into_response();
            credential_headers(&mut response);
            response
        },
    )
}

/// `POST /api/auth/clients/revoke`: revokes one client session but the caller's own.
async fn revoke_client_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let (session, _method) = match authenticated(&state.rpc.auth, headers.clone()).await {
        Ok(authenticated) => authenticated,
        Err(response) => return response,
    };
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite) {
        return scope_required(AuthEnvironmentScope::AccessWrite);
    }
    if let Err(response) = require_json(&headers) {
        return response;
    }
    let Ok(payload) = serde_json::from_str::<RevokeClientSessionPayload>(&body) else {
        return bad_request("the revoke payload");
    };
    if payload.session_id.as_ref() == session.session_id {
        return operation_forbidden();
    }
    let revoked = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.revoke_client_session(&session.session_id, payload.session_id.as_ref(), now_ms())
    })
    .await;
    let Some(Ok(revoked)) = revoked else {
        return internal_error();
    };
    json_response(json!({ "revoked": revoked }))
}

/// `POST /api/auth/clients/revoke-others`: revokes every other client session.
async fn revoke_other_client_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let (session, _method) = match authenticated(&state.rpc.auth, headers).await {
        Ok(authenticated) => authenticated,
        Err(response) => return response,
    };
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite) {
        return scope_required(AuthEnvironmentScope::AccessWrite);
    }
    let revoked_count = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.revoke_other_sessions(&session.session_id, now_ms())
    })
    .await;
    let Some(Ok(revoked_count)) = revoked_count else {
        return internal_error();
    };
    json_response(json!({ "revokedCount": revoked_count }))
}

/// A JSON success body that carries no cacheable credential material.
pub(crate) fn json_response(body: Value) -> Response {
    let mut response = (StatusCode::OK, Json(body)).into_response();
    credential_headers(&mut response);
    response
}

/// The app: the readiness proof, the environment descriptor, the RPC transport routes, then the
/// body limit and the browser API CORS layer over the whole router.
pub fn app(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = AppState {
        ctx,
        rpc: rpc.clone(),
    };
    let router = axum::Router::new()
        .route(DESKTOP_READINESS_PROOF_PATH, get(readiness_proof))
        .route(ENVIRONMENT_DESCRIPTOR_PATH, get(environment_descriptor))
        .route(AUTH_SESSION_PATH, get(auth_session))
        .route(AUTH_REVOKE_CLIENT_PATH, post(revoke_client_session))
        .route(
            AUTH_REVOKE_OTHER_CLIENTS_PATH,
            post(revoke_other_client_sessions),
        )
        .with_state(state.clone())
        .merge(crate::http_pairing::routes(rpc.clone()))
        .merge(crate::handlers_attachments::routes(Arc::clone(&state.ctx)))
        .merge(crate::handlers_orch_queries::routes(
            Arc::clone(&state.ctx),
            rpc.clone(),
        ))
        .merge(crate::handlers_projects_extra::routes(
            Arc::clone(&state.ctx),
            rpc.clone(),
        ))
        .merge(crate::handlers_scheduled_tasks::routes(Arc::clone(
            &state.ctx,
        )))
        .merge(crate::handlers_peer_links::routes(
            rpc.clone(),
            Arc::clone(&state.ctx),
        ))
        .merge(crate::handlers_guest::routes(
            rpc.clone(),
            Arc::clone(&state.ctx),
        ))
        .merge(crate::handlers_http_extra::routes(
            rpc.clone(),
            &state.ctx.paths.state_dir,
        ))
        .merge(t3_mcp::router(mcp_state(&state)))
        .merge(t3_rpc::ws::rpc_routes(rpc))
        .fallback_service(
            axum::routing::any(crate::static_web::fallback).with_state(Arc::clone(&state.ctx)),
        );
    let router = router.layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES));
    t3_rpc::cors::with_browser_api_cors(router)
}

/// `/mcp` bearer verification: only `mcp-client` sessions, through the shared auth store.
struct ServerMcpAuth(Arc<t3_rpc::auth::AuthStore>);

impl t3_mcp::McpAuthenticator for ServerMcpAuth {
    fn authenticate(&self, bearer_token: &str) -> Option<t3_mcp::McpPrincipal> {
        let authenticated = self
            .0
            .authenticate_mcp_bearer(bearer_token, now_ms())
            .ok()?;
        Some(t3_mcp::McpPrincipal {
            session_id: authenticated.session.session_id.clone(),
            subject: authenticated.session.subject.clone(),
            scopes: authenticated
                .session
                .scopes
                .iter()
                .filter_map(|scope| scope_text(*scope))
                .collect(),
        })
    }
}

/// The live orchestration bridge `/mcp` uses. It deliberately reuses the same launch and dispatch
/// paths as websocket clients instead of writing projection rows itself.
struct ServerMcpOrchestrator(Arc<ServerContext>);

fn orchestration_error(error: &t3_rpc::server::RpcFailure) -> String {
    match error {
        t3_rpc::server::RpcFailure::Fail(value) | t3_rpc::server::RpcFailure::Die(value) => value
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| value.to_string(), str::to_owned),
    }
}

impl t3_mcp::McpOrchestrator for ServerMcpOrchestrator {
    fn launch_thread(&self, input: Value) -> t3_mcp::OrchestratorFuture<'_> {
        Box::pin(async move {
            crate::handlers_launch::launch_thread(Arc::clone(&self.0), input)
                .await
                .map_err(|error| orchestration_error(&error))
        })
    }

    fn dispatch_command(&self, command: Value) -> t3_mcp::OrchestratorFuture<'_> {
        Box::pin(async move {
            crate::handlers::dispatch_command(&self.0, &command)
                .await
                .map_err(|error| orchestration_error(&error))
        })
    }

    fn interrupt_thread<'a>(&'a self, thread_id: &'a str) -> t3_mcp::OrchestratorFuture<'a> {
        Box::pin(async move {
            let projection = crate::handlers::load_projection(&self.0, thread_id)
                .await
                .map_err(|error| orchestration_error(&error))?;
            let run_id = projection
                .get("runs")
                .and_then(Value::as_array)
                .and_then(|runs| {
                    runs.iter().rev().find(|run| {
                        matches!(
                            run.get("status").and_then(Value::as_str),
                            Some("preparing" | "queued" | "starting" | "running" | "waiting")
                        )
                    })
                })
                .and_then(|run| run.get("id").and_then(Value::as_str))
                .ok_or_else(|| format!("Thread {thread_id} has no active run to interrupt."))?;
            let command = json!({
                "type": "run.interrupt",
                "commandId": crate::bootstrap::uuid_v4().map_err(|error| error.to_string())?,
                "threadId": thread_id,
                "runId": run_id,
            });
            crate::handlers::dispatch_command(&self.0, &command)
                .await
                .map_err(|error| orchestration_error(&error))
        })
    }
}

fn mcp_state(state: &AppState) -> t3_mcp::McpState {
    t3_mcp::McpState::new(
        Arc::clone(&state.ctx.pool),
        Arc::new(ServerMcpAuth(Arc::clone(&state.rpc.auth))),
        env!("T3_SERVER_VERSION"),
    )
    .with_orchestrator(Arc::new(ServerMcpOrchestrator(Arc::clone(&state.ctx))))
}

/// `layerDesktopReadinessProofRoute`: the proof only for a launch that was handed a secret.
async fn readiness_proof(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let Some(secret) = state
        .ctx
        .desktop_readiness_secret
        .as_deref()
        .filter(|secret| !secret.is_empty())
    else {
        return not_found();
    };
    let Some(challenge) = params
        .get(DESKTOP_READINESS_CHALLENGE_PARAM)
        .filter(|c| !c.is_empty())
    else {
        return not_found();
    };
    if challenge_too_long(challenge) {
        return not_found();
    }
    match desktop_readiness_proof(secret, challenge) {
        Ok(proof) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "text/plain")],
            proof,
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

/// The `ExecutionEnvironmentDescriptor` a client probes before it pairs.
async fn environment_descriptor(State(state): State<AppState>) -> Response {
    match serde_json::to_value(state.ctx.descriptor()) {
        Ok(value) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            value.to_string(),
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, HeaderMap::new()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use t3_contracts::EnvironmentId;
    use t3_shared::crypto::desktop_readiness_proof::DESKTOP_READINESS_CHALLENGE_MAX_LENGTH;
    use t3_shared::crypto::desktop_readiness_proof::is_valid_desktop_readiness_proof;

    fn test_context(secret: Option<&str>) -> Arc<ServerContext> {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = Arc::new(
            t3_sqlite::pool::SqlitePool::open(dir.path().join("statev2.sqlite"), 1)
                .expect("open state database"),
        );
        let inputs = crate::handlers::ConfigInputs {
            environment_id: EnvironmentId::decode("env-1").expect("environment id"),
            host: "127.0.0.1".to_owned(),
            desktop: false,
            cwd: "/tmp/t3".to_owned(),
            keybindings_config_path: dir.path().join("keybindings.json"),
            logs_dir: dir.path().join("logs"),
            database_migration: Some(7),
        };
        Arc::new(ServerContext {
            pool,
            config: crate::handlers::build_server_config(&inputs).expect("server config"),
            paths: crate::bootstrap::derive_server_paths(dir.path()),
            desktop_readiness_secret: secret.map(str::to_owned),
            shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
            terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
            effects_available: Arc::new(tokio::sync::Notify::new()),
            asset_signing_key: Arc::new(std::sync::OnceLock::new()),
            preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
            device_state: Arc::new(crate::handlers_device::DeviceState::default()),
            guest_signing_key: Arc::new(std::sync::OnceLock::new()),
            peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
            web_dist: None,
        })
    }

    fn rpc_state() -> t3_rpc::ws::RpcState {
        t3_rpc::ws::RpcState {
            auth: Arc::new(
                t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig::default())
                    .expect("auth store"),
            ),
            router: Arc::new(t3_rpc::server::RpcRouter::new()),
        }
    }
    async fn get(secret: Option<&str>, path: &str) -> (StatusCode, String) {
        let router = app(test_context(secret), rpc_state());
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, String::from_utf8_lossy(&body).to_string())
    }

    fn proof_uri(challenge: &str) -> String {
        format!("{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}")
    }

    #[tokio::test]
    async fn the_readiness_proof_answers_only_with_a_secret_and_a_valid_challenge() {
        let challenge = "abc";
        let (status, body) = get(Some("secret"), &proof_uri(challenge)).await;
        assert_eq!(status, StatusCode::OK, "case proof status");
        assert!(
            is_valid_desktop_readiness_proof("secret", challenge, &body),
            "case the proof is valid, got {body}"
        );

        let (status, body) = get(Some("secret"), DESKTOP_READINESS_PROOF_PATH).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case missing challenge");
        assert!(body.is_empty(), "case the 404 body is empty");

        let long = "a".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH + 1);
        let (status, _) = get(Some("secret"), &proof_uri(&long)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case a 129-unit challenge");

        let (status, _) = get(Some("secret"), &proof_uri("")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case an empty challenge");

        let (status, _) = get(None, &proof_uri(challenge)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case no readiness secret");
    }

    #[tokio::test]
    async fn the_environment_descriptor_decodes_and_unknown_paths_are_not_found() {
        let (status, body) = get(Some("secret"), ENVIRONMENT_DESCRIPTOR_PATH).await;
        assert_eq!(status, StatusCode::OK, "case descriptor status");
        let decoded: t3_contracts::environment::ExecutionEnvironmentDescriptor =
            serde_json::from_str(&body).expect("descriptor decodes");
        assert_eq!(
            decoded.environment_id.as_str(),
            "env-1",
            "case descriptor environment id"
        );
        let (status, _) = get(Some("secret"), "/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case unknown path");
    }

    async fn send(method: axum::http::Method, path: &str, body: Body) -> axum::response::Response {
        let router = app(test_context(Some("secret")), rpc_state());
        tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .body(body)
                .expect("request"),
        )
        .await
        .expect("response")
    }

    async fn send_with_length(path: &str, length: u64, body: Vec<u8>) -> axum::response::Response {
        let router = app(test_context(Some("secret")), rpc_state());
        tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(axum::http::Method::POST)
                .uri(path)
                .header(axum::http::header::CONTENT_LENGTH, length)
                .header(
                    axum::http::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(Body::from(body))
                .expect("request"),
        )
        .await
        .expect("response")
    }

    #[tokio::test]
    async fn cors_covers_every_route_and_the_body_limit_answers_413() {
        let preflight = send(axum::http::Method::OPTIONS, "/oauth/token", Body::empty()).await;
        assert_eq!(
            preflight.status(),
            StatusCode::NO_CONTENT,
            "case the oauth preflight"
        );
        assert_eq!(
            preflight
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the oauth preflight origin"
        );

        let descriptor = send(
            axum::http::Method::GET,
            ENVIRONMENT_DESCRIPTOR_PATH,
            Body::empty(),
        )
        .await;
        assert_eq!(
            descriptor.status(),
            StatusCode::OK,
            "case the descriptor status"
        );
        assert_eq!(
            descriptor
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the descriptor origin"
        );

        let fallback = send(axum::http::Method::GET, "/nope", Body::empty()).await;
        assert_eq!(
            fallback
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the unknown path origin"
        );

        let oversized = send_with_length(
            "/oauth/token",
            MAX_REQUEST_BODY_BYTES as u64 * 2,
            vec![b'x'; MAX_REQUEST_BODY_BYTES * 2],
        )
        .await;
        assert_eq!(
            oversized.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "case a 2 MiB body"
        );
    }

    /// An app whose auth store accepts one bootstrap credential, plus its session token.
    fn authorized_app() -> (axum::Router, String, String) {
        let auth = Arc::new(
            t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig {
                desktop_bootstrap_token: Some("bootstrap".to_owned()),
                ..t3_rpc::auth::AuthConfig::default()
            })
            .expect("auth store"),
        );
        let issued = auth
            .exchange_bootstrap_token("bootstrap", None, now_ms())
            .expect("the exchange");
        let rpc = t3_rpc::ws::RpcState {
            auth,
            router: Arc::new(t3_rpc::server::RpcRouter::new()),
        };
        (
            app(test_context(Some("secret")), rpc),
            issued.access_token,
            issued.session.session_id.clone(),
        )
    }

    /// Sends a request to a fresh app over the authorized store and returns status plus body.
    async fn send_auth(
        method: axum::http::Method,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let (router, _, _) = authorized_app();
        send_to(router, method, path, token, body).await
    }

    async fn send_to(
        router: axum::Router,
        method: axum::http::Method,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = axum::http::Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if body.is_some_and(|body| !body.is_empty()) {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        }
        let request = builder
            .body(Body::from(body.unwrap_or("").to_owned()))
            .expect("request");
        let response = tower::ServiceExt::oneshot(router, request)
            .await
            .expect("response");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let value: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("a JSON body")
        };
        (status, value)
    }

    #[tokio::test]
    async fn the_session_route_reports_the_bearer_session_state() {
        let (router, token, session_id) = authorized_app();
        let (status, body) = send_to(
            router.clone(),
            axum::http::Method::GET,
            AUTH_SESSION_PATH,
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the session status");
        assert_eq!(
            body["authenticated"],
            json!(true),
            "case the authenticated flag"
        );
        assert_eq!(
            body["sessionMethod"],
            json!("bearer-access-token"),
            "case the session method"
        );
        assert_eq!(
            body["sessionId"],
            json!(session_id),
            "case the session id, got {body}"
        );
        assert_eq!(
            body["auth"]["policy"],
            json!("loopback-browser"),
            "case the advertised auth policy"
        );
        let scopes = body["scopes"].as_array().expect("the scopes");
        assert!(
            scopes.iter().any(|scope| scope == "access:write"),
            "case the granted scopes, got {body}"
        );
        assert!(
            body["expiresAt"].as_str().is_some(),
            "case the expiry, got {body}"
        );

        let (status, body) = send_to(
            router.clone(),
            axum::http::Method::GET,
            AUTH_SESSION_PATH,
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case an anonymous session");
        assert_eq!(
            body["authenticated"],
            json!(false),
            "case the anonymous flag"
        );
        assert!(
            body.get("scopes").is_none(),
            "case an anonymous session carries no scopes, got {body}"
        );

        let (status, body) = send_to(
            router,
            axum::http::Method::GET,
            AUTH_SESSION_PATH,
            Some("nope"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case an unknown credential");
        assert_eq!(
            body["authenticated"],
            json!(false),
            "case an unknown credential"
        );
    }

    #[tokio::test]
    async fn the_session_route_accepts_the_session_cookie() {
        let (router, token, _session_id) = authorized_app();
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(axum::http::Method::GET)
                .uri(AUTH_SESSION_PATH)
                .header(axum::http::header::COOKIE, format!("t3_session={token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
        assert_eq!(response.status(), StatusCode::OK, "case the cookie status");
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&bytes).expect("a JSON body");
        assert_eq!(
            body["authenticated"],
            json!(true),
            "case the authenticated flag, got {body}"
        );
        assert_eq!(
            body["sessionMethod"],
            json!("bearer-access-token"),
            "case the session method, got {body}"
        );
    }

    #[tokio::test]
    async fn cookies_from_other_origins_and_non_json_bodies_are_refused() {
        let (router, token, _session_id) = authorized_app();
        let request = |origin: Option<&'static str>| {
            let mut builder = axum::http::Request::builder()
                .method(axum::http::Method::GET)
                .uri(AUTH_SESSION_PATH)
                .header(axum::http::header::COOKIE, format!("t3_session={token}"))
                .header(axum::http::header::HOST, "127.0.0.1:3773");
            if let Some(origin) = origin {
                builder = builder
                    .header(axum::http::header::ORIGIN, origin)
                    .header("sec-fetch-site", "cross-site");
            }
            builder.body(Body::empty()).expect("request")
        };
        for (origin, expected) in [
            (None, true),
            (Some("http://127.0.0.1:3773"), true),
            (Some("https://evil.example"), false),
        ] {
            let response = tower::ServiceExt::oneshot(router.clone(), request(origin))
                .await
                .expect("response");
            let bytes = response
                .into_body()
                .collect()
                .await
                .expect("body")
                .to_bytes();
            let body: Value = serde_json::from_slice(&bytes).expect("a JSON body");
            assert_eq!(
                body["authenticated"],
                json!(expected),
                "case origin {origin:?}"
            );
        }
        let plain = axum::http::Request::builder()
            .method(axum::http::Method::POST)
            .uri(AUTH_REVOKE_CLIENT_PATH)
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(axum::http::header::CONTENT_TYPE, "text/plain")
            .body(Body::from(r#"{"sessionId":"other"}"#))
            .expect("request");
        let response = tower::ServiceExt::oneshot(router, plain)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "case text/plain"
        );
    }

    #[tokio::test]
    async fn revoking_a_client_session_needs_a_credential_and_a_scope() {
        let (status, body) = send_auth(
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            None,
            Some(r#"{"sessionId":"other"}"#),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case a missing credential"
        );
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case the error tag, got {body}"
        );
        assert_eq!(
            body["reason"],
            json!("missing_credential"),
            "case the reason, got {body}"
        );

        // A session that holds no `access:write` scope is refused with the scope it lacks.
        let auth = Arc::new(
            t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig {
                desktop_bootstrap_token: Some("bootstrap".to_owned()),
                ..t3_rpc::auth::AuthConfig::default()
            })
            .expect("auth store"),
        );
        let limited = auth
            .exchange_bootstrap_token(
                "bootstrap",
                Some(&[AuthEnvironmentScope::OrchestrationRead]),
                now_ms(),
            )
            .expect("the exchange")
            .access_token;
        let router = app(
            test_context(None),
            t3_rpc::ws::RpcState {
                auth,
                router: Arc::new(t3_rpc::server::RpcRouter::new()),
            },
        );
        let (status, body) = send_to(
            router,
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            Some(&limited),
            Some(r#"{"sessionId":"other"}"#),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "case a session without the scope"
        );
        assert_eq!(
            body["_tag"],
            json!("EnvironmentScopeRequiredError"),
            "case the scope error tag, got {body}"
        );
        assert_eq!(
            body["requiredScope"],
            json!("access:write"),
            "case the legacy scope, got {body}"
        );
        assert_eq!(
            body["requiredPermission"],
            json!("access:write"),
            "case the required permission, got {body}"
        );

        let (status, body) = send_auth(
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            Some("nope"),
            Some(r#"{"sessionId":"other"}"#),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case an unknown credential, got {body}"
        );
    }

    #[tokio::test]
    async fn revoking_the_own_session_is_forbidden_and_other_sessions_are_revoked() {
        let (router, token, session_id) = authorized_app();
        let (status, body) = send_to(
            router.clone(),
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            Some(&token),
            Some(&json!({ "sessionId": session_id }).to_string()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "case revoking the own session"
        );
        assert_eq!(
            body["_tag"],
            json!("EnvironmentOperationForbiddenError"),
            "case the forbidden tag, got {body}"
        );
        assert_eq!(
            body["reason"],
            json!("current_session_revoke_not_allowed"),
            "case the reason, got {body}"
        );

        let (status, body) = send_to(
            router.clone(),
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            Some(&token),
            Some(r#"{"sessionId":5}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "case a malformed payload");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentHttpBadRequestError"),
            "case the bad request tag, got {body}"
        );

        let (status, body) = send_to(
            router,
            axum::http::Method::POST,
            AUTH_REVOKE_OTHER_CLIENTS_PATH,
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the revoke-others status");
        assert_eq!(
            body["revokedCount"],
            json!(0),
            "case only the caller's own session existed, got {body}"
        );
    }

    #[tokio::test]
    async fn blank_session_ids_are_bad_requests_and_dpop_headers_are_invalid() {
        let (router, token, _session_id) = authorized_app();
        for session_id in [r#"{"sessionId":"   "}"#, r#"{"sessionId":""}"#] {
            let (status, body) = send_to(
                router.clone(),
                axum::http::Method::POST,
                AUTH_REVOKE_CLIENT_PATH,
                Some(&token),
                Some(session_id),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "case {session_id}");
            assert_eq!(
                body["_tag"],
                json!("EnvironmentHttpBadRequestError"),
                "case {session_id}, got {body}"
            );
        }
        let request = axum::http::Request::builder()
            .method(axum::http::Method::POST)
            .uri(AUTH_REVOKE_CLIENT_PATH)
            .header(axum::http::header::AUTHORIZATION, format!("dpop {token}"))
            .body(Body::from(""))
            .expect("request");
        let response = tower::ServiceExt::oneshot(router, request)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "case a DPoP scheme header"
        );
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&bytes).expect("a JSON body");
        assert_eq!(
            body["reason"],
            json!("invalid_credential"),
            "case the reason, got {body}"
        );
    }
    #[tokio::test]
    async fn revoking_a_client_session_ends_that_credential() {
        let now = now_ms();
        let repository = Arc::new(t3_rpc::auth::MemorySessionRepository::new());
        // A second client session, written straight into the repository, that the route revokes.
        t3_rpc::auth::SessionRepository::create_session(
            repository.as_ref(),
            &t3_rpc::auth::AuthSessionRecord {
                session_id: "other-session".to_owned(),
                subject: "client-2".to_owned(),
                scopes: vec![AuthEnvironmentScope::AccessRead],
                method: ServerAuthSessionMethod::BrowserSessionCookie,
                issued_at_ms: now,
                expires_at_ms: now + 60_000,
                last_connected_at_ms: None,
                revoked_at_ms: None,
                proof_key_thumbprint: None,
            },
        )
        .expect("the other session");
        let store = t3_rpc::auth::AuthStore::with_repository(
            t3_rpc::auth::AuthConfig {
                desktop_bootstrap_token: Some("bootstrap".to_owned()),
                ..t3_rpc::auth::AuthConfig::default()
            },
            [7u8; 32],
            repository.clone() as Arc<dyn t3_rpc::auth::SessionRepository>,
        );
        let first = store
            .exchange_bootstrap_token("bootstrap", None, now)
            .expect("the exchange");
        let router = app(
            test_context(None),
            t3_rpc::ws::RpcState {
                auth: Arc::new(store),
                router: Arc::new(t3_rpc::server::RpcRouter::new()),
            },
        );
        let (status, body) = send_to(
            router.clone(),
            axum::http::Method::POST,
            AUTH_REVOKE_CLIENT_PATH,
            Some(&first.access_token),
            Some(r#"{"sessionId":"other-session"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the revoke status");
        assert_eq!(
            body["revoked"],
            json!(true),
            "case the revoke flag, got {body}"
        );
        assert!(
            t3_rpc::auth::SessionRepository::list_active_sessions(repository.as_ref(), now + 1)
                .expect("the sessions")
                .iter()
                .all(|session| session.session_id != "other-session"),
            "case the revoked session is gone"
        );

        let (status, body) = send_to(
            router,
            axum::http::Method::POST,
            AUTH_REVOKE_OTHER_CLIENTS_PATH,
            Some(&first.access_token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the revoke-others status");
        assert_eq!(
            body["revokedCount"],
            json!(0),
            "case the other session is already revoked, got {body}"
        );
    }
}
