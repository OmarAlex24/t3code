//! `POST /mcp`, `GET /mcp` and `DELETE /mcp`: auth, JSON-RPC 2.0 dispatch and session teardown.
//!
//! The transport follows `apps/server/src/mcp/McpHttpServer.ts`: an `Origin` header is refused
//! before credentials, bearer tokens verify against [`McpAuthenticator`], `initialize` opens an
//! `Mcp-Session-Id` session, and every other request must present one.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use serde_json::{Value, json};

use crate::tools;
use crate::{MCP_CLIENT_SUBJECT, MCP_PATH, McpState};

/// The protocol versions this endpoint speaks; the first is the fallback for clients that offer
/// an unknown one (`mcpProtocols` in `McpHttpServer.ts`).
const MCP_PROTOCOLS: [&str; 2] = ["2025-06-18", "2026-07-28"];

/// The fallback protocol version, the first of `MCP_PROTOCOLS`.
const FALLBACK_PROTOCOL: &str = MCP_PROTOCOLS[0];

/// The JSON-RPC 2.0 parse error.
const PARSE_ERROR: i64 = -32700;
/// The JSON-RPC 2.0 invalid request error.
const INVALID_REQUEST_ERROR: i64 = -32600;
/// The JSON-RPC 2.0 method not found error.
const METHOD_NOT_FOUND: i64 = -32601;
/// The JSON-RPC 2.0 invalid params error.
const INVALID_PARAMS: i64 = -32602;

/// The `/mcp` router, mounting the endpoint at [`MCP_PATH`].
pub fn router(state: McpState) -> axum::Router {
    axum::Router::new()
        .route(MCP_PATH, any(handle_route))
        .with_state(std::sync::Arc::new(state))
}

async fn handle_route(State(state): State<std::sync::Arc<McpState>>, request: Request) -> Response {
    handle(state, request).await
}

/// The 401 `invalid_mcp_credential` body of `unauthorized()` in `McpHttpServer.ts`.
fn unauthorized_body() -> Value {
    json!({
        "error": "invalid_mcp_credential",
        "message": "A valid T3 Code MCP credential is required."
    })
}

fn unauthorized() -> Response {
    let mut response = (StatusCode::UNAUTHORIZED, axum::Json(unauthorized_body())).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn empty(status: StatusCode) -> Response {
    status.into_response()
}

fn json_error(id: &Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        })),
    )
        .into_response()
}

fn json_result(id: &Value, result: &Value) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
    )
        .into_response()
}

/// Verifies the `Authorization` header against [`McpAuthenticator`].
async fn authenticate(
    state: &McpState,
    headers: &HeaderMap,
) -> Result<crate::McpPrincipal, Response> {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        tracing::debug!(
            reason = "missing_authorization_header",
            "rejected /mcp request"
        );
        return Err(unauthorized());
    };
    let mut parts = value.splitn(2, ' ');
    let scheme = parts.next().unwrap_or_default();
    let token = parts.next().unwrap_or_default().trim();
    if !scheme.eq_ignore_ascii_case("bearer") {
        tracing::debug!(reason = "unsupported_scheme", "rejected /mcp request");
        return Err(unauthorized());
    }
    if token.is_empty() {
        tracing::debug!(reason = "missing_bearer_token", "rejected /mcp request");
        return Err(unauthorized());
    }
    let auth = std::sync::Arc::clone(&state.auth);
    let token_owned = token.to_owned();
    let principal = tokio::task::spawn_blocking(move || auth.authenticate(&token_owned))
        .await
        .ok()
        .flatten();
    let Some(principal) = principal else {
        tracing::debug!(reason = "unknown_or_expired_token", "rejected /mcp request");
        return Err(unauthorized());
    };
    // The endpoint rechecks the subject; sessions of other principals cannot drive `/mcp`.
    if principal.subject != MCP_CLIENT_SUBJECT {
        tracing::debug!(reason = "unknown_or_expired_token", "rejected /mcp request");
        return Err(unauthorized());
    }
    Ok(principal)
}

/// The `Mcp-Session-Id` header value, or `None` when absent or not valid ASCII.
fn session_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ModeLimit {
    pub(crate) runtime: &'static str,
    pub(crate) interaction: &'static str,
}

fn parse_mode_limit(headers: &HeaderMap) -> Result<Option<ModeLimit>, Response> {
    let Some(raw) = headers
        .get("t3-mode-limit")
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(None);
    };
    let raw = raw.trim();
    let Some((runtime, interaction)) = raw.split_once('/') else {
        return Err(invalid_mode_limit());
    };
    let runtime = match runtime {
        "approval-required" => "approval-required",
        "auto-accept-edits" => "auto-accept-edits",
        "auto" => "auto",
        "full-access" => "full-access",
        _ => return Err(invalid_mode_limit()),
    };
    let interaction = match interaction {
        "default" => "default",
        "plan" => "plan",
        _ => return Err(invalid_mode_limit()),
    };
    if runtime.len() + interaction.len() + 1 != raw.len() {
        return Err(invalid_mode_limit());
    }
    Ok(Some(ModeLimit {
        runtime,
        interaction,
    }))
}

fn invalid_mode_limit() -> Response {
    let mut response = (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({ "error": "invalid_mode_limit" })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn handle(state: std::sync::Arc<McpState>, request: Request) -> Response {
    // The transport allows no browser Origin; refuse it before credentials.
    if request.headers().contains_key(header::ORIGIN) {
        return empty(StatusCode::FORBIDDEN);
    }
    let method = request.method().clone();
    // SSE (`GET /mcp`) is not ported, so only POST and DELETE are served.
    if method != Method::POST && method != Method::DELETE {
        let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
        response.headers_mut().insert(
            header::ALLOW,
            header::HeaderValue::from_static("POST, DELETE"),
        );
        return response;
    }
    let mode_limit = match parse_mode_limit(request.headers()) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let Ok(principal) = authenticate(&state, request.headers()).await else {
        return unauthorized();
    };
    let (parts, body_stream) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body_stream, 4 * 1024 * 1024).await else {
        return json_error(&Value::Null, PARSE_ERROR, "Parse error");
    };
    let headers = parts.headers;

    if method == Method::DELETE {
        return handle_delete(&state, &principal, &headers);
    }

    let message: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(message) => message,
        Err(_) => return json_error(&Value::Null, PARSE_ERROR, "Parse error"),
    };

    // `initialize` opens the session and needs none.
    if message.get("method").and_then(Value::as_str) == Some("initialize") {
        let offered = message
            .get("params")
            .and_then(|params| params.get("protocolVersion"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let protocol = if MCP_PROTOCOLS.contains(&offered) {
            offered
        } else {
            FALLBACK_PROTOCOL
        };
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        return handle_initialize(&state, &principal, &id, protocol);
    }

    let Some(session_header) = session_id(&headers) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    // A foreign or unknown session id is indistinguishable from one that never existed.
    if state
        .sessions
        .resolve(&session_header, &principal.session_id)
        .is_err()
    {
        return empty(StatusCode::NOT_FOUND);
    }

    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let is_notification = message.get("id").is_none();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if is_notification {
        // Notifications carry no response; the MCP transport answers them with an empty 202.
        return empty(StatusCode::ACCEPTED);
    }
    match method.as_str() {
        "tools/list" => json_result(&id, &json!({ "tools": tools::tool_descriptors() })),
        "tools/call" => handle_tool_call(&state, &principal, &message, &id, mode_limit).await,
        other => {
            let message = format!("Method not found: {other}");
            json_error(&id, METHOD_NOT_FOUND, &message)
        }
    }
}

fn handle_initialize(
    state: &McpState,
    principal: &crate::McpPrincipal,
    id: &Value,
    protocol: &str,
) -> Response {
    let Some(session) = state
        .sessions
        .issue(MCP_CLIENT_SUBJECT, &principal.session_id)
    else {
        return json_error(
            id,
            INVALID_REQUEST_ERROR,
            "Unable to issue a session identifier.",
        );
    };
    let mut response = json_result(
        id,
        &json!({
            "protocolVersion": protocol,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "t3-code", "version": state.server_version }
        }),
    );
    if let Ok(value) = header::HeaderValue::from_str(&session) {
        response.headers_mut().insert("mcp-session-id", value);
    }
    response
}

fn handle_delete(
    state: &McpState,
    principal: &crate::McpPrincipal,
    headers: &HeaderMap,
) -> Response {
    let Some(session) = session_id(headers) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    if state
        .sessions
        .revoke(&session, &principal.session_id)
        .is_err()
    {
        return empty(StatusCode::NOT_FOUND);
    }
    empty(StatusCode::OK)
}

async fn handle_tool_call(
    state: &std::sync::Arc<McpState>,
    principal: &crate::McpPrincipal,
    message: &Value,
    id: &Value,
    mode_limit: Option<ModeLimit>,
) -> Response {
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let Some(name) = name else {
        return json_error(id, INVALID_PARAMS, "Invalid params: name is required.");
    };
    let arguments = params.get("arguments");
    match tools::call_tool(
        &state.pool,
        &name,
        arguments,
        &principal.scopes,
        state.orchestrator.as_ref(),
        mode_limit.map(|limit| (limit.runtime, limit.interaction)),
    )
    .await
    {
        Ok(result) => json_result(
            id,
            &json!({
                "content": [{ "type": "text", "text": result.to_string() }],
                "structuredContent": result,
                "isError": false
            }),
        ),
        Err(error) => {
            // Tool failures keep the failure message and drop the code (`ToolFailures.ts`).
            let message = error.message().to_owned();
            json_result(
                id,
                &json!({
                    "content": [{ "type": "text", "text": message }],
                    "isError": true
                }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use t3_sqlite::pool::SqlitePool;
    use tower::ServiceExt;

    use super::*;
    use crate::McpAuthenticator;

    /// The `mcp-client` token of auth session `session:1`, holding the scope the tools read with.
    struct FakeAuth;

    impl McpAuthenticator for FakeAuth {
        fn authenticate(&self, bearer_token: &str) -> Option<crate::McpPrincipal> {
            (bearer_token == "good-token").then(|| crate::McpPrincipal {
                session_id: "session:1".to_owned(),
                subject: crate::MCP_CLIENT_SUBJECT.to_owned(),
                scopes: vec![tools::ORCHESTRATION_READ_SCOPE.to_owned()],
            })
        }
    }

    /// A second `mcp-client` token, owned by auth session `session:2`.
    struct OtherSessionAuth;

    impl McpAuthenticator for OtherSessionAuth {
        fn authenticate(&self, bearer_token: &str) -> Option<crate::McpPrincipal> {
            (bearer_token == "other-token").then(|| crate::McpPrincipal {
                session_id: "session:2".to_owned(),
                subject: crate::MCP_CLIENT_SUBJECT.to_owned(),
                scopes: vec![tools::ORCHESTRATION_READ_SCOPE.to_owned()],
            })
        }
    }

    /// A token of auth session `session:1` that was granted no scope at all.
    struct UnscopedAuth;

    impl McpAuthenticator for UnscopedAuth {
        fn authenticate(&self, bearer_token: &str) -> Option<crate::McpPrincipal> {
            (bearer_token == "good-token").then(|| crate::McpPrincipal {
                session_id: "session:1".to_owned(),
                subject: crate::MCP_CLIENT_SUBJECT.to_owned(),
                scopes: vec![],
            })
        }
    }

    struct SubjectAuth;

    impl McpAuthenticator for SubjectAuth {
        fn authenticate(&self, bearer_token: &str) -> Option<crate::McpPrincipal> {
            (bearer_token == "good-token").then(|| crate::McpPrincipal {
                session_id: "session:1".to_owned(),
                subject: "someone-else".to_owned(),
                scopes: vec![],
            })
        }
    }

    async fn test_pool() -> SqlitePool {
        let path = tempfile::NamedTempFile::new()
            .expect("temp file")
            .into_temp_path();
        let pool = SqlitePool::open(&path, 1).expect("pool");
        pool.write(|conn| t3_sqlite::migrations::run_all(conn).map(|_| ()))
            .await
            .expect("migrate");
        pool
    }

    fn state(pool: SqlitePool) -> McpState {
        McpState::new(
            std::sync::Arc::new(pool),
            std::sync::Arc::new(FakeAuth),
            "0.0.0-test",
        )
    }

    fn state_with(
        pool: std::sync::Arc<SqlitePool>,
        auth: std::sync::Arc<dyn McpAuthenticator>,
    ) -> McpState {
        McpState::new(pool, auth, "0.0.0-test")
    }

    async fn post(
        state: McpState,
        body: Value,
        headers: Vec<(String, String)>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut builder = Request::builder().method(Method::POST).uri("/mcp");
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        let response = router(state)
            .oneshot(
                builder
                    .body(Body::from(body.to_string()))
                    .expect("request body"),
            )
            .await
            .expect("router response");
        let status = response.status();
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value, session)
    }

    #[tokio::test]
    async fn origin_is_refused_before_credentials() {
        let pool = test_pool().await;
        let (status, _, _) = post(
            state(pool),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![
                ("origin".to_owned(), "https://evil.example".to_owned()),
                ("authorization".to_owned(), "Bearer good-token".to_owned()),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "Origin is refused");
    }

    #[tokio::test]
    async fn missing_credentials_are_unauthorized() {
        let pool = test_pool().await;
        let (status, body, _) = post(
            state(pool),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![],
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "missing auth is 401");
        assert_eq!(body["error"], json!("invalid_mcp_credential"));
    }

    #[tokio::test]
    async fn wrong_subject_is_unauthorized() {
        let pool = test_pool().await;
        let state = McpState::new(
            std::sync::Arc::new(pool),
            std::sync::Arc::new(SubjectAuth),
            "0.0.0-test",
        );
        let (status, _, _) = post(
            state,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "wrong subject is 401");
    }

    #[tokio::test]
    async fn initialize_issues_a_session() {
        let pool = test_pool().await;
        let (status, body, session) = post(
            state(pool),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "initialize succeeds");
        assert_eq!(body["result"]["protocolVersion"], json!("2025-06-18"));
        assert_eq!(body["result"]["serverInfo"]["name"], json!("t3-code"));
        let session = session.expect("session header");
        assert_eq!(session.len(), 32, "session ids are 128-bit hex");
    }

    #[tokio::test]
    async fn requests_without_a_session_are_rejected() {
        let pool = test_pool().await;
        let state = state(pool);
        let (status, _, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "missing session header is 400"
        );
        let (status, _, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            vec![
                ("authorization".to_owned(), "Bearer good-token".to_owned()),
                ("mcp-session-id".to_owned(), "nope".to_owned()),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "unknown session is 404");
    }

    #[tokio::test]
    async fn tools_list_and_call_work_after_initialize() {
        let pool = test_pool().await;
        let state = state(pool);
        let (_, _, session) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        let session = session.expect("session header");
        let auth = vec![("authorization".to_owned(), "Bearer good-token".to_owned())];
        let mut headers = auth.clone();
        headers.push(("mcp-session-id".to_owned(), session.clone()));

        let (status, body, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            headers.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "tools/list succeeds");
        let tools = body["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 17, "seventeen core tools are listed");

        let (status, body, _) = post(
            state.clone(),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "orchestrator_capabilities", "arguments": {}}
            }),
            headers.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "tools/call succeeds");
        assert_eq!(body["result"]["isError"], json!(false));
        assert_eq!(
            body["result"]["structuredContent"]["providers"][0]["providerInstanceId"],
            json!("devReplay")
        );

        let (status, body, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "t3_thread_read", "arguments": {"threadId": "missing"}}}),
            headers.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "tool failures are results");
        assert_eq!(body["result"]["isError"], json!(true));
        assert_eq!(
            body["result"]["content"][0]["text"],
            json!("Thread missing was not found.")
        );

        // Notifications get the empty 202.
        let (status, body, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            headers.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "notifications are 202");
        assert_eq!(body, Value::Null, "notifications carry no body");

        // Unknown methods with an id get -32601.
        let (status, body, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 5, "method": "bogus/method"}),
            headers,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "unknown methods answer");
        assert_eq!(body["error"]["code"], json!(-32601));
    }

    #[tokio::test]
    async fn malformed_bodies_are_parse_errors() {
        let pool = test_pool().await;
        let builder = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "Bearer good-token");
        let response = router(state(pool))
            .oneshot(builder.body(Body::from("{not json")).expect("request body"))
            .await
            .expect("router response");
        assert_eq!(response.status(), StatusCode::OK, "parse errors answer");
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body: Value = serde_json::from_slice(&bytes).expect("json body");
        assert_eq!(body["error"]["code"], json!(-32700), "parse error code");
    }

    #[tokio::test]
    async fn get_is_not_allowed_and_delete_revokes() {
        let pool = test_pool().await;
        let state = state(pool);
        let response = router(state.clone())
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/mcp")
                    .header("authorization", "Bearer good-token")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router response");
        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "GET is 405"
        );

        let (_, _, session) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        let session = session.expect("session header");
        let response = router(state.clone())
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/mcp")
                    .header("authorization", "Bearer good-token")
                    .header("mcp-session-id", session.clone())
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router response");
        assert_eq!(response.status(), StatusCode::OK, "DELETE revokes");

        let (status, _, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            vec![
                ("authorization".to_owned(), "Bearer good-token".to_owned()),
                ("mcp-session-id".to_owned(), session),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "revoked sessions are gone");
    }

    #[tokio::test]
    async fn a_foreign_session_id_is_not_found() {
        let owner = state_with(
            std::sync::Arc::new(test_pool().await),
            std::sync::Arc::new(FakeAuth),
        );
        let (_, _, session) = post(
            owner.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        let session = session.expect("session header");
        // The same state and registry, a different bearer: only the principal changes.
        let mut state = owner.clone();
        state.auth = std::sync::Arc::new(OtherSessionAuth);

        let (status, _, _) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            vec![
                ("authorization".to_owned(), "Bearer other-token".to_owned()),
                ("mcp-session-id".to_owned(), session.clone()),
            ],
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "another principal cannot drive the session"
        );

        let response = router(state)
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/mcp")
                    .header("authorization", "Bearer other-token")
                    .header("mcp-session-id", session.clone())
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router response");
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "another principal cannot close the session"
        );

        let (status, _, _) = post(
            owner,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
            vec![
                ("authorization".to_owned(), "Bearer good-token".to_owned()),
                ("mcp-session-id".to_owned(), session),
            ],
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "case the owner still holds the session"
        );
    }

    #[tokio::test]
    async fn only_post_and_delete_are_served() {
        let pool = test_pool().await;
        let response = router(state(pool))
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/mcp")
                    .header("authorization", "Bearer good-token")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router response");
        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "PUT is 405"
        );
        assert_eq!(
            response
                .headers()
                .get("allow")
                .and_then(|value| value.to_str().ok()),
            Some("POST, DELETE"),
            "405 names the served methods"
        );
    }

    #[tokio::test]
    async fn a_token_without_the_scope_is_refused_a_tool() {
        let pool = test_pool().await;
        let state = state_with(std::sync::Arc::new(pool), std::sync::Arc::new(UnscopedAuth));
        let (_, _, session) = post(
            state.clone(),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            vec![("authorization".to_owned(), "Bearer good-token".to_owned())],
        )
        .await;
        let session = session.expect("session header");
        let (status, body, _) = post(
            state,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "t3_thread_list", "arguments": {}}
            }),
            vec![
                ("authorization".to_owned(), "Bearer good-token".to_owned()),
                ("mcp-session-id".to_owned(), session),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the call answers as a result");
        assert_eq!(
            body["result"]["isError"],
            json!(true),
            "case the call is refused"
        );
        assert_eq!(
            body["result"]["content"][0]["text"],
            json!("The orchestration:read scope is required to call t3_thread_list."),
            "case the refusal names the scope"
        );
    }
}
