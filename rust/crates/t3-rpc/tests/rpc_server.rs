//! End-to-end checks of the RPC transport routes and the WebSocket session loop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use futures_util::{SinkExt, Stream, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use t3_contracts::auth::AuthEnvironmentScope;
use t3_rpc::auth::AuthConfig;
use t3_rpc::server::{RpcFailure, RpcRequestContext, RpcRouter};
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
        auth: Arc::new(t3_rpc::auth::AuthStore::new(AuthConfig {
            desktop_bootstrap_token: Some(FIXED_TOKEN.to_owned()),
            desktop_bootstrap_secret: Some(SECRET.to_owned()),
        })),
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
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value: Value = serde_json::from_slice(&bytes).expect("json body");
    (status, value)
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
    let (status, body) = post(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, None),
        None,
    )
    .await;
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

    // Bad credential, unknown scope, wrong grant.
    let (status, body) = post(&app, "/oauth/token", &exchange_body("nope", None), None).await;
    assert_eq!(status, 400, "bad credential: {body}");
    assert_eq!(body["error"], "invalid_grant");
    let (status, body) = post(
        &app,
        "/oauth/token",
        &exchange_body(FIXED_TOKEN, Some("not:a:scope")),
        None,
    )
    .await;
    assert_eq!(status, 400, "unknown scope: {body}");
    assert_eq!(body["error"], "invalid_scope");
    let bad_grant = exchange_body(FIXED_TOKEN, None).replace(
        "urn:ietf:params:oauth:grant-type:token-exchange",
        "password",
    );
    let (status, body) = post(&app, "/oauth/token", &bad_grant, None).await;
    assert_eq!(status, 400, "bad grant: {body}");
    assert_eq!(body["error"], "unsupported_grant_type");
    let renew = exchange_body(FIXED_TOKEN, None).replace(
        "urn:t3:params:oauth:token-type:environment-bootstrap",
        "urn:ietf:params:oauth:token-type:access_token",
    );
    let (status, body) = post(&app, "/oauth/token", &renew, None).await;
    assert_eq!(status, 400, "renewal: {body}");
    assert_eq!(body["error"], "invalid_request");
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
        "{\"_tag\":\"Request\",\"id\":\"2\",\"tag\":\"projects.mutate\",\"payload\":{},\"headers\":[]}",
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"_tag": "Exit", "requestId": "2", "exit": {"_tag": "Failure", "cause": [{"_tag": "Die", "defect": "RPC method projects.mutate is not served by this server yet."}]}}),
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
