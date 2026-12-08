//! End-to-end checks of the RPC transport routes and the WebSocket session loop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use futures_util::{SinkExt, Stream, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::fmt::Write as _;
use t3_contracts::auth::{AuthEnvironmentScope, AuthWebSocketTicketUse};
use t3_rpc::auth::{AuthConfig, SESSION_TTL_MS};
use t3_rpc::http_types::{
    EnvironmentAuthInvalidError, EnvironmentAuthInvalidReason, EnvironmentRequestInvalidError,
    EnvironmentRequestInvalidReason,
};
use t3_rpc::server::{MAX_IN_FLIGHT_PER_CONNECTION, RpcFailure, RpcRequestContext, RpcRouter};
use t3_rpc::ws::{RpcState, rpc_routes};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as ClientMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt;

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const FIXED_TOKEN: &str = "test-bootstrap-token";
const SECRET: &str = "test-secret";

/// A stream that never produces an item and sets a flag when dropped.
struct NeverStream(Arc<AtomicBool>);

impl Stream for NeverStream {
    type Item = Result<Value, RpcFailure>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}

impl Drop for NeverStream {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn test_router() -> (Arc<RpcRouter>, Arc<AtomicBool>) {
    let dropped = Arc::new(AtomicBool::new(false));
    let endless_flag = Arc::clone(&dropped);
    let router = Arc::new(
        RpcRouter::new()
            .unary("agentSessions.scan", |_context: RpcRequestContext| async {
                Ok(json!({"echo": "scanned"}))
            })
            .unary("issues.list", |_context: RpcRequestContext| async {
                Err(RpcFailure::Fail(json!({"_tag": "TestFailure"})))
            })
            .unary(
                "server.runStorageCleanup",
                |_context: RpcRequestContext| async { Ok(Value::Null) },
            )
            .stream("issues.candidates", |_context: RpcRequestContext| {
                futures_util::stream::iter(vec![Ok(json!(0)), Ok(json!(1)), Ok(json!(2))])
            })
            .stream("issues.comments", move |_context: RpcRequestContext| {
                NeverStream(Arc::clone(&endless_flag))
            }),
    );
    (router, dropped)
}

fn build_state(router: Arc<RpcRouter>) -> RpcState {
    RpcState {
        auth: Arc::new(
            t3_rpc::auth::AuthStore::new(AuthConfig {
                desktop_bootstrap_token: Some(FIXED_TOKEN.to_owned()),
                desktop_bootstrap_secret: Some(SECRET.to_owned()),
            })
            .expect("auth store"),
        ),
        router,
    }
}

async fn spawn(app: Router) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    addr
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis()
        .try_into()
        .expect("millis fit i64")
}

fn request(
    method: &str,
    uri: &str,
    headers: [(&str, &str); 2],
    body: &str,
) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(headers[0].0, headers[0].1)
        .header(headers[1].0, headers[1].1)
        .body(axum::body::Body::from(body.to_owned()))
        .expect("request")
}

const NO_HEADERS: [(&str, &str); 2] = [
    ("content-type", "application/x-www-form-urlencoded"),
    ("x-extra", "1"),
];

fn exchange_body(subject_token: &str, scope: Option<&str>) -> String {
    let mut fields = vec![
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", subject_token),
        (
            "subject_token_type",
            "urn:t3:params:oauth:token-type:environment-bootstrap",
        ),
        (
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ];
    if let Some(scope) = scope {
        fields.push(("scope", scope));
    }
    fields
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

async fn post(app: &Router, uri: &str, body: &str, bearer: Option<&str>) -> (u16, Value) {
    let (status, value, _headers) = post_full(app, uri, body, bearer).await;
    (status, value)
}

/// `post`, keeping the response headers so cache-policy assertions can read them.
async fn post_full(
    app: &Router,
    uri: &str,
    body: &str,
    bearer: Option<&str>,
) -> (u16, Value, Vec<(String, String)>) {
    let request = match bearer {
        Some(token) => request(
            "POST",
            uri,
            [
                ("authorization", &format!("Bearer {token}")),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            body,
        ),
        None => request("POST", uri, NO_HEADERS, body),
    };
    let response = app.clone().oneshot(request).await.expect("oneshot");
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value, headers)
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

/// The credential cache headers every auth response must carry.
fn assert_credential_headers(headers: &[(String, String)], label: &str) {
    assert_eq!(
        header(headers, "cache-control").as_deref(),
        Some("no-store"),
        "case {label} cache-control"
    );
    assert_eq!(
        header(headers, "pragma").as_deref(),
        Some("no-cache"),
        "case {label} pragma"
    );
}

/// Asserts the socket closed, or panics with what the client saw instead.
async fn recv_close_within(ws: &mut WsStream, label: &str) {
    let outcome = tokio::time::timeout(Duration::from_secs(2), ws.next()).await;
    let described = format!("{outcome:?}");
    let closed = !matches!(
        outcome,
        Ok(Some(Ok(ClientMessage::Text(_)
            | ClientMessage::Binary(_)
            | ClientMessage::Ping(_)
            | ClientMessage::Pong(_))))
    );
    assert!(
        closed,
        "expected {label} to close the socket, got {described}"
    );
}

/// A stream that counts how many of them exist right now.
struct CountedStream {
    live: Arc<AtomicUsize>,
}

impl Stream for CountedStream {
    type Item = Result<Value, RpcFailure>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}

impl Drop for CountedStream {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn get(app: &Router, uri: &str) -> (u16, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri(uri)
                .body(axum::body::Body::from(""))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    (status, value)
}

/// Exchanges a token and issues a ticket, returning the ticket value.
async fn ticket_for(app: &Router, scope: Option<&str>, path: &str) -> String {
    let (status, body) = post(
        app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, scope),
        None,
    )
    .await;
    assert_eq!(status, 200, "exchange failed: {body}");
    let token = body["access_token"].as_str().expect("access_token");
    let (status, body) = post(app, path, "", Some(token)).await;
    assert_eq!(status, 200, "ticket failed: {body}");
    body["ticket"].as_str().expect("ticket").to_owned()
}

/// Exchanges a bootstrap credential and returns the issued access token body.
async fn exchange(app: &Router) -> Value {
    let (status, body) = post(app, "/oauth/token", &exchange_body(FIXED_TOKEN, None), None).await;
    assert_eq!(status, 200, "the exchange failed: {body}");
    body
}

async fn connect(addr: std::net::SocketAddr, ticket: &str) -> WsStream {
    let url = format!("ws://{addr}/ws?orchestrationProtocol=2&wsTicket={ticket}");
    let (stream, _) = connect_async(url).await.expect("connect");
    stream
}

async fn send_text(ws: &mut WsStream, text: &str) {
    ws.send(ClientMessage::Text(text.to_owned().into()))
        .await
        .expect("send");
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("recv timed out")
        .expect("recv error")
        .expect("recv closed");
    let text = match message {
        ClientMessage::Text(text) => text,
        other => panic!("expected a text frame, got {other:?}"),
    };
    serde_json::from_str(&text).expect("json frame")
}

async fn recv_nothing_within(ws: &mut WsStream, duration: Duration) -> bool {
    tokio::time::timeout(duration, ws.next()).await.is_err()
}

#[tokio::test]
async fn ws_without_protocol_returns_426() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let (status, body) = get(&app, "/ws").await;
    assert_eq!(status, 426, "status for {body}");
    assert_eq!(
        body,
        json!({
            "code": "orchestration_protocol_incompatible",
            "message": "Update this client to one that supports orchestration protocol 2.",
            "orchestrationProtocolVersion": 2,
        }),
        "426 body"
    );
}

#[tokio::test]
async fn ws_without_credentials_returns_401() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let (status, _body) = get(&app, "/ws?orchestrationProtocol=2").await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn ws_with_tampered_ticket_returns_401() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let (claims, _signature) = ticket.split_once('.').expect("ticket shape");
    let tampered = format!("x{claims}.AAAA");
    let (status, _body) = get(
        &app,
        &format!("/ws?orchestrationProtocol=2&wsTicket={tampered}"),
    )
    .await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn token_exchange_shapes() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));

    // Fixed token, full scopes.
    let (status, body, headers) = post_full(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, None),
        None,
    )
    .await;
    assert_credential_headers(&headers, "success");
    assert_eq!(status, 200, "fixed exchange: {body}");
    assert_eq!(
        body["issued_token_type"],
        "urn:ietf:params:oauth:token-type:access_token"
    );
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 30 * 24 * 60 * 60);
    assert!(
        body["scope"]
            .as_str()
            .expect("scope")
            .contains("settings:write")
    );

    // Secret-derived token.
    let derived = t3_shared::crypto::desktop_bootstrap_token::current_desktop_bootstrap_token(
        SECRET,
        now_ms(),
    )
    .expect("derived token");
    let (status, body) = post(&app, "/oauth/token", &exchange_body(&derived, None), None).await;
    assert_eq!(status, 200, "derived exchange: {body}");

    // Scope narrowing keeps the requested order.
    let (status, body) = post(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, Some("orchestration:read orchestration:read")),
        None,
    )
    .await;
    assert_eq!(status, 200, "narrowed exchange: {body}");
    assert_eq!(body["scope"], "orchestration:read");
}

#[tokio::test]
async fn token_exchange_error_bodies() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));

    // Bad credential: a typed 401 body.
    let (status, body, headers) =
        post_full(&app, "/oauth/token", &exchange_body("nope", None), None).await;
    assert_credential_headers(&headers, "bad credential");
    assert_eq!(status, 401, "bad credential: {body}");
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("bad credential body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::InvalidCredential
    );

    // A scope that decodes as nothing grantable is a typed 400.
    let (status, body, headers) = post_full(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, Some("not:a:scope")),
        None,
    )
    .await;
    assert_credential_headers(&headers, "unknown scope");
    assert_eq!(status, 400, "unknown scope: {body}");
    let invalid = serde_json::from_value::<EnvironmentRequestInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("unknown scope body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentRequestInvalidReason::InvalidScope
    );

    // A syntactically invalid scope list is the same typed 400.
    let (status, body, _headers) = post_full(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, Some("a b")),
        None,
    )
    .await;
    assert_eq!(status, 400, "empty scope: {body}");
    let invalid = serde_json::from_value::<EnvironmentRequestInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("empty scope body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentRequestInvalidReason::InvalidScope
    );

    // A payload the schema cannot decode gets an empty 400 body.
    let bad_grant = exchange_body(FIXED_TOKEN, None).replace(
        "urn:ietf:params:oauth:grant-type:token-exchange",
        "password",
    );
    let (status, body, headers) = post_full(&app, "/oauth/token", &bad_grant, None).await;
    assert_credential_headers(&headers, "bad grant");
    assert_eq!(status, 400, "bad grant: {body}");
    assert_eq!(body, Value::Null, "bad grant body must be empty");

    // Access-token renewal is not supported: 401 with the DPoP challenge.
    let renew = exchange_body(FIXED_TOKEN, None).replace(
        "urn:t3:params:oauth:token-type:environment-bootstrap",
        "urn:ietf:params:oauth:token-type:access_token",
    );
    let (status, body, headers) = post_full(&app, "/oauth/token", &renew, None).await;
    assert_credential_headers(&headers, "renewal");
    assert_eq!(status, 401, "renewal: {body}");
    assert_eq!(
        header(&headers, "www-authenticate").as_deref(),
        Some("DPoP")
    );
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("renewal body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::InvalidCredential
    );

    // Renewal with a scope is a 400 invalid_scope.
    let renew_scoped = exchange_body(FIXED_TOKEN, Some("orchestration:read")).replace(
        "urn:t3:params:oauth:token-type:environment-bootstrap",
        "urn:ietf:params:oauth:token-type:access_token",
    );
    let (status, body, _headers) = post_full(&app, "/oauth/token", &renew_scoped, None).await;
    assert_eq!(status, 400, "renewal with scope: {body}");
    let invalid = serde_json::from_value::<EnvironmentRequestInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("renewal scope body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentRequestInvalidReason::InvalidScope
    );
}

#[tokio::test]
async fn ticket_paths_and_ws_connection() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let (status, body) = post(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, None),
        None,
    )
    .await;
    assert_eq!(status, 200, "exchange: {body}");
    let token = body["access_token"]
        .as_str()
        .expect("access_token")
        .to_owned();

    // Bare path issues a ticket without an audience.
    let (status, body) = post(&app, "/api/auth/websocket-ticket", "", Some(&token)).await;
    assert_eq!(status, 200, "bare ticket: {body}");
    let bare_ticket = body["ticket"].as_str().expect("ticket").to_owned();
    assert!(
        body["expiresAt"]
            .as_str()
            .expect("expiresAt")
            .ends_with('Z')
    );

    // Both audience paths.
    for (path, _use) in [
        ("/api/auth/websocket-ticket/rpc", "rpc"),
        ("/api/auth/websocket-ticket/media", "media"),
    ] {
        let (status, body) = post(&app, path, "", Some(&token)).await;
        assert_eq!(status, 200, "ticket {path}: {body}");
    }
    let (status, _body) = post(&app, "/api/auth/websocket-ticket/nope", "", Some(&token)).await;
    assert_eq!(status, 400, "unknown use");
    let (status, _body) = post(&app, "/api/auth/websocket-ticket", "", None).await;
    assert_eq!(status, 401, "missing bearer");

    // A ticket opens /ws and answers Ping.
    let mut ws = connect(addr, &bare_ticket).await;
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(recv_json(&mut ws).await, json!({"_tag": "Pong"}));
}

#[tokio::test]
async fn ping_pong_and_unary_calls() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(recv_json(&mut ws).await, json!({"_tag": "Pong"}));

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"1\",\"tag\":\"agentSessions.scan\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Success", "value": {"echo": "scanned"}}})
    );

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":2,\"tag\":\"issues.list\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({
            "_tag": "Exit",
            "requestId": 2,
            "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"_tag": "TestFailure"}}]}
        })
    );
}

#[tokio::test]
async fn scope_denied_then_success_on_same_socket() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(
        &app,
        Some("orchestration:read"),
        "/api/auth/websocket-ticket",
    )
    .await;
    let mut ws = connect(addr, &ticket).await;

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"1\",\"tag\":\"server.runStorageCleanup\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    let exit = recv_json(&mut ws).await;
    assert_eq!(exit["_tag"], "Exit", "scope denial: {exit}");
    let error = &exit["exit"]["cause"][0]["error"];
    assert_eq!(exit["exit"]["cause"][0]["_tag"], "Fail");
    assert_eq!(
        error["_tag"], "EnvironmentAuthorizationError",
        "denial tag: {error}"
    );
    assert_eq!(
        error["requiredPermission"],
        json!(AuthEnvironmentScope::SettingsWrite),
        "denial requiredPermission: {error}"
    );
    assert_eq!(
        error["message"],
        "The authenticated token is missing required scope: settings:write."
    );

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"2\",\"tag\":\"agentSessions.scan\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await["exit"]["value"],
        json!({"echo": "scanned"}),
        "same-socket success after denial"
    );
}

#[tokio::test]
async fn finite_stream_waits_for_acks() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"s1\",\"tag\":\"issues.candidates\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Chunk", "requestId": "s1", "values": [0]}),
        "first chunk"
    );
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "second chunk must wait for the Ack"
    );
    send_text(&mut ws, "{\"_tag\":\"Ack\",\"requestId\":\"s1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Chunk", "requestId": "s1", "values": [1]}),
        "second chunk"
    );
    send_text(&mut ws, "{\"_tag\":\"Ack\",\"requestId\":\"s1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Chunk", "requestId": "s1", "values": [2]}),
        "third chunk"
    );
    send_text(&mut ws, "{\"_tag\":\"Ack\",\"requestId\":\"s1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "s1", "exit": {"_tag": "Success", "value": null}}),
        "stream exit"
    );
}

#[tokio::test]
async fn interrupt_ends_the_endless_stream() {
    let (router, dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"i1\",\"tag\":\"issues.comments\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    send_text(&mut ws, "{\"_tag\":\"Interrupt\",\"requestId\":\"i1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "i1", "exit": {"_tag": "Failure", "cause": [{"_tag": "Interrupt"}]}}),
        "interrupt exit"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !dropped.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        dropped.load(Ordering::SeqCst),
        "endless stream must be dropped"
    );
}

#[tokio::test]
async fn unknown_tag_and_unserved_method_die() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"1\",\"tag\":\"nope\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": [{"_tag": "Die", "defect": "Unknown request tag: nope"}]}}),
        "unknown tag"
    );

    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"2\",\"tag\":\"device.easAccount\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "2", "exit": {"_tag": "Failure", "cause": [{"_tag": "Die", "defect": "RPC method device.easAccount is not served by this server yet."}]}}),
        "payload-dependent method"
    );
}

#[tokio::test]
async fn eof_closes_the_socket() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;
    send_text(&mut ws, "{\"_tag\":\"Eof\"}").await;
    let outcome = tokio::time::timeout(Duration::from_secs(2), ws.next()).await;
    match outcome {
        Ok(Some(Ok(ClientMessage::Close(_)) | Err(_)) | None) => {}
        other => panic!("expected the server to close, got {other:?}"),
    }
}

#[tokio::test]
async fn ticket_routes_carry_the_credential_cache_headers() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let (status, body, headers) = post_full(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, None),
        None,
    )
    .await;
    assert_eq!(status, 200, "exchange: {body}");
    let token = body["access_token"]
        .as_str()
        .expect("access_token")
        .to_owned();
    assert_credential_headers(&headers, "exchange");

    let (status, body, headers) =
        post_full(&app, "/api/auth/websocket-ticket", "", Some(&token)).await;
    assert_eq!(status, 200, "bare ticket: {body}");
    assert_credential_headers(&headers, "bare ticket");

    let (status, body, headers) = post_full(&app, "/api/auth/websocket-ticket/rpc", "", None).await;
    assert_eq!(status, 401, "missing bearer: {body}");
    assert_credential_headers(&headers, "missing bearer");
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("missing bearer body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::MissingCredential
    );

    let (status, body, headers) =
        post_full(&app, "/api/auth/websocket-ticket", "", Some("unknown")).await;
    assert_eq!(status, 401, "unknown bearer: {body}");
    assert_credential_headers(&headers, "unknown bearer");
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("unknown bearer body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::InvalidCredential
    );

    // An unknown ticket use is a payload decode failure: an empty 400.
    let (status, body, _headers) =
        post_full(&app, "/api/auth/websocket-ticket/nope", "", Some(&token)).await;
    assert_eq!(status, 400, "unknown use: {body}");
    assert_eq!(body, Value::Null, "unknown use body must be empty");
}

#[tokio::test]
async fn ws_401_bodies_are_typed() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;

    let (status, body) = get(&app, "/ws?orchestrationProtocol=2").await;
    assert_eq!(status, 401);
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("missing credential body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::MissingCredential
    );

    let (status, body) = get(&app, "/ws?orchestrationProtocol=2&wsTicket=garbage").await;
    assert_eq!(status, 401);
    let invalid = serde_json::from_value::<EnvironmentAuthInvalidError>(body.clone())
        .unwrap_or_else(|error| panic!("invalid credential body {body}: {error}"));
    assert_eq!(
        invalid.reason,
        EnvironmentAuthInvalidReason::InvalidCredential
    );

    // The percent-encoded ticket of a live session connects and serves a call.
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let whole = ticket.bytes().fold(String::new(), |mut acc, byte| {
        let _ = write!(acc, "%{byte:02X}");
        acc
    });
    let url = format!("ws://{addr}/ws?orchestrationProtocol=2&wsTicket={whole}");
    let mut ws = connect_async(url)
        .await
        .unwrap_or_else(|error| panic!("connect with {whole}: {error}"))
        .0;
    send_text(
        &mut ws,
        "{\"_tag\":\"Request\",\"id\":\"1\",\"tag\":\"agentSessions.scan\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await["exit"]["value"],
        json!({"echo": "scanned"}),
        "percent-encoded ticket call"
    );
}

/// A request frame with the given id and tag.
fn request_frame(id: &Value, tag: &str) -> String {
    format!(r#"{{"_tag":"Request","id":{id},"tag":"{tag}","payload":{{}},"headers":[]}}"#)
}

fn notification_frame(id: &Value, tag: &str) -> String {
    format!(
        r#"{{"_tag":"Request","id":{id},"tag":"{tag}","payload":{{}},"headers":[],"isNotification":true}}"#
    )
}

fn discard_frame(id: &Value, tag: &str) -> String {
    format!(
        r#"{{"_tag":"Request","id":{id},"tag":"{tag}","payload":{{}},"headers":[],"discard":true}}"#
    )
}

/// An ordered method's requests run in arrival order: the slow first write still lands first.
#[tokio::test]
async fn ordered_method_requests_run_in_arrival_order() {
    let landed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&landed);
    let router = Arc::new(
        RpcRouter::new()
            .unary("agentSessions.scan", move |context: RpcRequestContext| {
                let record = Arc::clone(&record);
                async move {
                    let n = context.payload["n"].as_u64().unwrap_or_default();
                    if n == 1 {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    record.lock().expect("record").push(n);
                    Ok(Value::Null)
                }
            })
            .ordered("agentSessions.scan"),
    );
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(
        &app,
        Some("orchestration:read"),
        "/api/auth/websocket-ticket",
    )
    .await;
    let mut ws = connect(addr, &ticket).await;
    for n in [1, 2] {
        send_text(
            &mut ws,
            &format!(
                r#"{{"_tag":"Request","id":"o{n}","tag":"agentSessions.scan","payload":{{"n":{n}}},"headers":[]}}"#
            ),
        )
        .await;
    }
    for _ in 0..2 {
        let exit = recv_json(&mut ws).await;
        assert_eq!(exit["exit"]["_tag"], "Success", "ordered exit: {exit}");
    }
    assert_eq!(*landed.lock().expect("landed"), vec![1, 2]);
}

/// P0-3: a panicking unary handler dies, frees its request id and leaves the session usable.
#[tokio::test]
async fn panicking_unary_handler_dies_and_frees_the_request_id() {
    let router = Arc::new(
        RpcRouter::new()
            .unary("issues.list", |_context: RpcRequestContext| async {
                panic!("handler exploded");
            })
            .unary("agentSessions.scan", |_context: RpcRequestContext| async {
                Ok(json!({"echo": "scanned"}))
            }),
    );
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(&mut ws, &request_frame(&json!("p1"), "issues.list")).await;
    let exit = recv_json(&mut ws).await;
    assert_eq!(
        exit["exit"]["cause"][0]["_tag"], "Die",
        "panic exit: {exit}"
    );
    assert_eq!(
        exit["exit"]["cause"][0]["defect"], "RPC handler for issues.list panicked",
        "panic exit: {exit}"
    );

    // The same id is free again for a request that succeeds.
    send_text(&mut ws, &request_frame(&json!("p1"), "agentSessions.scan")).await;
    assert_eq!(
        recv_json(&mut ws).await["exit"]["value"],
        json!({"echo": "scanned"}),
        "reuse of the panicked request id"
    );

    send_text(&mut ws, "{\"_tag\":\"Eof\"}").await;
    recv_close_within(&mut ws, "a panicked unary request").await;
}

/// P0-3: a stream that panics on its first poll also ends with one die exit.
#[tokio::test]
async fn panicking_stream_handler_dies_and_frees_the_request_id() {
    let router = Arc::new(
        RpcRouter::new()
            .stream("issues.candidates", |_context: RpcRequestContext| {
                futures_util::stream::once(async { panic!("stream exploded") })
            })
            .unary("agentSessions.scan", |_context: RpcRequestContext| async {
                Ok(json!({"echo": "scanned"}))
            }),
    );
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(&mut ws, &request_frame(&json!("s1"), "issues.candidates")).await;
    let exit = recv_json(&mut ws).await;
    assert_eq!(
        exit["exit"]["cause"][0]["_tag"], "Die",
        "panic exit: {exit}"
    );
    assert_eq!(
        exit["exit"]["cause"][0]["defect"], "RPC handler for issues.candidates panicked",
        "panic exit: {exit}"
    );

    send_text(&mut ws, &request_frame(&json!("s1"), "agentSessions.scan")).await;
    assert_eq!(
        recv_json(&mut ws).await["exit"]["value"],
        json!({"echo": "scanned"}),
        "reuse of the panicked stream id"
    );

    send_text(&mut ws, "{\"_tag\":\"Eof\"}").await;
    recv_close_within(&mut ws, "a panicked stream request").await;
}

/// P1-1: one Ack releases exactly one Chunk, however many duplicate Acks arrive.
#[tokio::test]
async fn one_ack_releases_exactly_one_chunk() {
    let router = Arc::new(RpcRouter::new().stream(
        "issues.candidates",
        |_context: RpcRequestContext| {
            futures_util::stream::iter((0..10).map(|index| Ok(json!(index))))
        },
    ));
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(&mut ws, &request_frame(&json!("c1"), "issues.candidates")).await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Chunk", "requestId": "c1", "values": [0]}),
        "first chunk"
    );
    let duplicates = vec![json!({"_tag": "Ack", "requestId": "c1"}); 5];
    let duplicates = serde_json::to_string(&duplicates).expect("ack batch");
    send_text(&mut ws, &duplicates).await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Chunk", "requestId": "c1", "values": [1]}),
        "exactly one chunk per Ack batch"
    );
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "duplicate Acks must not release a second chunk"
    );

    let mut chunks = 2usize;
    for index in 2..10 {
        send_text(&mut ws, "{\"_tag\":\"Ack\",\"requestId\":\"c1\"}").await;
        let message = recv_json(&mut ws).await;
        assert_eq!(message["_tag"], json!("Chunk"), "case {index}: {message}");
        assert_eq!(message["values"][0], index, "chunk {index} value");
        chunks += 1;
    }
    assert_eq!(chunks, 10, "ten chunks in total");
    send_text(&mut ws, "{\"_tag\":\"Ack\",\"requestId\":\"c1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "c1", "exit": {"_tag": "Success", "value": null}}),
        "stream exit"
    );
}

/// P1-4: a numeric and a string id are different requests, and one interrupt keeps the other.
#[tokio::test]
async fn numeric_and_string_request_keys_are_distinct() {
    let live = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(AtomicUsize::new(0));
    let router = Arc::new(RpcRouter::new().stream("issues.comments", {
        let live = Arc::clone(&live);
        let started = Arc::clone(&started);
        move |_context: RpcRequestContext| {
            live.fetch_add(1, Ordering::SeqCst);
            started.fetch_add(1, Ordering::SeqCst);
            CountedStream {
                live: Arc::clone(&live),
            }
        }
    }));
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(&mut ws, &request_frame(&json!(1), "issues.comments")).await;
    send_text(&mut ws, &request_frame(&json!("1"), "issues.comments")).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while live.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        live.load(Ordering::SeqCst),
        2,
        "id 1 and id \"1\" must both be running"
    );

    send_text(&mut ws, "{\"_tag\":\"Interrupt\",\"requestId\":\"1\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": [{"_tag": "Interrupt"}]}}),
        "interrupt of the string id"
    );
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "interrupting one request must not touch the other"
    );
    assert_eq!(
        live.load(Ordering::SeqCst),
        1,
        "the numeric request keeps running"
    );
    assert_eq!(started.load(Ordering::SeqCst), 2, "both requests started");

    // The connection still serves calls while the other request runs.
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Pong"}),
        "still alive"
    );
}

/// P1-4: two concurrent notifications with the same id both run and both stay silent.
#[tokio::test]
async fn two_notifications_with_one_id_both_run() {
    let calls = Arc::new(AtomicUsize::new(0));
    let router = Arc::new(RpcRouter::new().unary("agentSessions.scan", {
        let calls = Arc::clone(&calls);
        move |_context: RpcRequestContext| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"echo": "scanned"}))
            }
        }
    }));
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    send_text(
        &mut ws,
        &notification_frame(&json!("n"), "agentSessions.scan"),
    )
    .await;
    send_text(
        &mut ws,
        &notification_frame(&json!("n"), "agentSessions.scan"),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while calls.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2, "both notifications ran");
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "notifications get no reply"
    );
}

/// P1-4: `discard` answers its failures and acknowledges once, then stays quiet.
#[tokio::test]
async fn discard_answers_failures_then_one_acknowledgement() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(
        &app,
        Some("orchestration:read"),
        "/api/auth/websocket-ticket",
    )
    .await;
    let mut ws = connect(addr, &ticket).await;

    // A scope-denied discard call still returns its failure.
    send_text(
        &mut ws,
        &discard_frame(&json!("d1"), "server.runStorageCleanup"),
    )
    .await;
    let exit = recv_json(&mut ws).await;
    assert_eq!(
        exit["exit"]["cause"][0]["_tag"], "Fail",
        "discard denial: {exit}"
    );
    assert_eq!(
        exit["exit"]["cause"][0]["error"]["_tag"], "EnvironmentAuthorizationError",
        "discard denial: {exit}"
    );

    // An unknown tag still dies.
    send_text(&mut ws, &discard_frame(&json!("d2"), "nope")).await;
    let exit = recv_json(&mut ws).await;
    assert_eq!(
        exit["exit"]["cause"][0]["_tag"], "Die",
        "discard unknown tag: {exit}"
    );
    assert_eq!(
        exit["exit"]["cause"][0]["defect"], "Unknown request tag: nope",
        "discard unknown tag: {exit}"
    );

    // A valid call gets exactly one Exit(Success null).
    send_text(&mut ws, &discard_frame(&json!("d3"), "agentSessions.scan")).await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "d3", "exit": {"_tag": "Success", "value": null}}),
        "discard acknowledgement"
    );
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "a discarded call answers once"
    );
}

/// P1-7: a Request and an Interrupt for one id produce exactly one terminal Exit.
#[tokio::test]
async fn request_and_interrupt_in_one_frame_exit_once() {
    let router = Arc::new(
        RpcRouter::new().unary("agentSessions.scan", |_context: RpcRequestContext| async {
            Ok(json!({"echo": "scanned"}))
        }),
    );
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    let mut cases = 0usize;
    for index in 0..50 {
        let id = json!(index);
        let frame = format!(
            "[{},{{\"_tag\":\"Interrupt\",\"requestId\":{id}}}]",
            request_frame(&id, "agentSessions.scan")
        );
        send_text(&mut ws, &frame).await;
        let exit = recv_json(&mut ws).await;
        let tag = exit["exit"]["cause"][0]["_tag"]
            .as_str()
            .unwrap_or_default();
        assert!(
            tag == "Interrupt" || tag == "Die" || exit["exit"]["_tag"] == "Success",
            "case {index}: unexpected exit {exit}"
        );
        assert_eq!(exit["requestId"], id, "case {index}: {exit}");
        assert!(
            recv_nothing_within(&mut ws, Duration::from_millis(100)).await,
            "case {index}: a second terminal exit arrived: {}",
            recv_json(&mut ws).await
        );
        cases += 1;
    }
    assert_eq!(cases, 50, "every case was checked");
}

/// Asserts no `Exit` arrives, tolerating an already closed socket.
async fn assert_no_exit_within(ws: &mut WsStream, duration: Duration, label: &str) {
    if let Ok(Some(Ok(ClientMessage::Text(text)))) = tokio::time::timeout(duration, ws.next()).await
    {
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        assert_ne!(
            value["_tag"], "Exit",
            "{label}: an unexpected Exit arrived: {text}"
        );
    }
}

/// Waits until `flag` is set, then reports whether it became true in time.
async fn wait_for_flag(flag: &AtomicBool) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !flag.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    flag.load(Ordering::SeqCst)
}

/// P0-1: a second bootstrap exchange replaces the session and closes the open socket.
#[tokio::test]
async fn replacing_the_session_closes_the_socket() {
    let (router, dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;
    send_text(&mut ws, &request_frame(&json!("w1"), "issues.comments")).await;
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Pong"}),
        "socket is live"
    );

    let (status, body) = post(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, None),
        None,
    )
    .await;
    assert_eq!(status, 200, "replacement exchange: {body}");

    recv_close_within(&mut ws, "the replaced socket").await;
    assert!(
        wait_for_flag(&dropped).await,
        "the endless stream must be dropped with the session"
    );
    assert_no_exit_within(
        &mut ws,
        Duration::from_millis(300),
        "a request after replacement",
    )
    .await;
}

/// P0-1: revoking a session closes every socket that used it.
#[tokio::test]
async fn revoking_the_session_closes_the_socket() {
    let (router, dropped) = test_router();
    let state = build_state(router);
    let auth = Arc::clone(&state.auth);
    let app = rpc_routes(state);
    let addr = spawn(app.clone()).await;
    let issued = auth
        .exchange_bootstrap_token(FIXED_TOKEN, None, now_ms())
        .expect("exchange");
    let ticket = auth
        .issue_ws_ticket(&issued.session, None, now_ms())
        .expect("ticket")
        .ticket;
    let mut ws = connect(addr, &ticket).await;
    send_text(&mut ws, &request_frame(&json!("w1"), "issues.comments")).await;
    // The Pong proves the endless stream already started, in frame order.
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Pong"}),
        "socket is live"
    );

    assert!(
        auth.revoke_session(&issued.session.session_id),
        "the session must exist"
    );
    recv_close_within(&mut ws, "the revoked socket").await;
    assert!(
        wait_for_flag(&dropped).await,
        "the endless stream must be dropped with the session"
    );
}

/// P0-1: a session that reaches its expiry closes its socket without any revocation.
#[tokio::test]
async fn an_expiring_session_closes_the_socket() {
    let (router, dropped) = test_router();
    let state = build_state(router);
    let auth = Arc::clone(&state.auth);
    let app = rpc_routes(state);
    let addr = spawn(app.clone()).await;
    // A session minted near the end of its 30-day TTL: still valid, expiring in ~300 ms.
    let issued = auth
        .exchange_bootstrap_token(FIXED_TOKEN, None, now_ms() - SESSION_TTL_MS + 300)
        .expect("exchange");
    assert!(auth.is_session_active(&issued.session.session_id, now_ms()));
    let ticket = auth
        .issue_ws_ticket(&issued.session, None, now_ms())
        .expect("ticket")
        .ticket;
    let mut ws = connect(addr, &ticket).await;
    send_text(&mut ws, &request_frame(&json!("w1"), "issues.comments")).await;
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Pong"}),
        "socket is live"
    );

    recv_close_within(&mut ws, "the expiring socket").await;
    assert!(
        wait_for_flag(&dropped).await,
        "the endless stream must be dropped when the session expires"
    );
}

/// P1-2: the JSON codec is text-only, so a binary frame closes the socket.
#[tokio::test]
async fn a_binary_frame_closes_the_socket() {
    let (router, _dropped) = test_router();
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;
    ws.send(ClientMessage::Binary(vec![1, 2, 3].into()))
        .await
        .expect("send binary");
    recv_close_within(&mut ws, "a binary frame").await;
}

/// P1-5: the 129th concurrent request dies while the first 128 keep running.
#[tokio::test]
async fn the_connection_caps_concurrent_requests() {
    let live = Arc::new(AtomicUsize::new(0));
    let router = Arc::new(RpcRouter::new().stream("issues.comments", {
        let live = Arc::clone(&live);
        move |_context: RpcRequestContext| {
            live.fetch_add(1, Ordering::SeqCst);
            CountedStream {
                live: Arc::clone(&live),
            }
        }
    }));
    let app = rpc_routes(build_state(router));
    let addr = spawn(app.clone()).await;
    let ticket = ticket_for(&app, None, "/api/auth/websocket-ticket").await;
    let mut ws = connect(addr, &ticket).await;

    let frames = (1..=MAX_IN_FLIGHT_PER_CONNECTION as u64 + 1)
        .map(|index| request_frame(&json!(index), "issues.comments"))
        .collect::<Vec<_>>();
    send_text(&mut ws, &format!("[{}]", frames.join(","))).await;

    let exit = recv_json(&mut ws).await;
    assert_eq!(
        exit,
        json!({
            "_tag": "Exit",
            "requestId": MAX_IN_FLIGHT_PER_CONNECTION as u64 + 1,
            "exit": {"_tag": "Failure", "cause": [{"_tag": "Die", "defect": "Too many concurrent requests on this connection"}]}
        }),
        "the request past the cap: {exit}"
    );
    assert_eq!(
        live.load(Ordering::SeqCst),
        MAX_IN_FLIGHT_PER_CONNECTION,
        "the first 128 requests must all be running"
    );
    assert!(
        recv_nothing_within(&mut ws, Duration::from_millis(300)).await,
        "nothing else may arrive"
    );
    assert_eq!(
        live.load(Ordering::SeqCst),
        MAX_IN_FLIGHT_PER_CONNECTION,
        "the running requests must not be dropped"
    );
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Pong"}),
        "still alive"
    );
}

#[tokio::test]
async fn a_revoked_session_ends_its_ticket() {
    let (router, _dropped) = test_router();
    let state = build_state(router);
    let auth = Arc::clone(&state.auth);
    let app = rpc_routes(state);
    let addr = spawn(app.clone()).await;

    let issued = exchange(&app).await;
    let token = issued["access_token"].as_str().expect("access_token");
    let session_id = auth
        .authenticate_bearer(token, now_ms())
        .expect("the bearer")
        .session_id
        .clone();
    let (status, body) = post(&app, "/api/auth/websocket-ticket", "", Some(token)).await;
    assert_eq!(status, 200, "the ticket failed: {body}");
    let ticket = body["ticket"].as_str().expect("ticket").to_owned();
    assert!(
        body["expiresAt"].as_str().is_some(),
        "case the expiry, got {body}"
    );

    // While the session lives, the ticket opens a socket.
    let mut ws = connect(addr, &ticket).await;
    send_text(&mut ws, "{\"_tag\":\"Ping\"}").await;
    assert_eq!(
        recv_json(&mut ws).await["_tag"],
        json!("Pong"),
        "case the live session answers"
    );

    // Revoking the session kills the ticket, like TS `verifyWebSocketToken`.
    assert!(
        auth.revoke_session_at(&session_id, now_ms())
            .expect("the revoke"),
        "case the revoked row"
    );
    assert!(
        auth.verify_ws_ticket(&ticket, AuthWebSocketTicketUse::Rpc, now_ms())
            .is_err(),
        "case the dead ticket is refused"
    );
    let (status, body) = post(&app, "/api/auth/websocket-ticket", "", Some(token)).await;
    assert_eq!(
        status, 401,
        "case the revoked session cannot mint, got {body}"
    );
    assert_eq!(
        body["_tag"],
        json!("EnvironmentAuthInvalidError"),
        "case the error tag, got {body}"
    );
    // The WebSocket handshake itself refuses the dead ticket.
    let url = format!("ws://{addr}/ws?orchestrationProtocol=2&wsTicket={ticket}");
    let outcome = tokio::time::timeout(Duration::from_secs(5), connect_async(url)).await;
    match outcome {
        Ok(Err(_)) | Err(_) => {}
        Ok(Ok(_)) => panic!("the revoked session's ticket opened a socket"),
    }
}
