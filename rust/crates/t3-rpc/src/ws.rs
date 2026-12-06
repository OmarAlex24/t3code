//! The axum routes of the RPC transport: token exchange, WebSocket tickets and `/ws` (lane F1-09A).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Form, FromRequest, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use t3_contracts::auth::{
    AUTH_ACCESS_TOKEN_TYPE, AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE, AUTH_TOKEN_EXCHANGE_GRANT_TYPE,
    AuthEnvironmentScope, AuthWebSocketTicketUse,
};
use t3_contracts::environment::{
    ORCHESTRATION_PROTOCOL_QUERY_PARAM, ORCHESTRATION_PROTOCOL_VERSION,
    ORCHESTRATION_PROTOCOL_VERSION_TEXT,
};
use t3_contracts::js::js_trim;

use crate::auth::{AuthError, AuthSession, AuthStore};
use crate::http_types::EnvironmentHttpUnauthorizedError;
use crate::server::{RpcRouter, serve_session};

/// What the RPC transport routes share.
#[derive(Clone)]
pub struct RpcState {
    /// Sessions and tickets.
    pub auth: Arc<AuthStore>,
    /// The served RPC methods.
    pub router: Arc<RpcRouter>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(0))
}

fn scope_text(scope: AuthEnvironmentScope) -> String {
    serde_json::to_value(scope)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    (
        status,
        Json(json!({"error": code, "error_description": description})),
    )
        .into_response()
}

fn unauthorized(message: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(EnvironmentHttpUnauthorizedError {
            tag: crate::http_types::HttpUnauthorizedTag::Tag,
            message: message.to_owned(),
        }),
    )
        .into_response()
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

/// `POST /oauth/token`, `POST /api/auth/websocket-ticket[/{use}]` and `GET /ws`.
pub fn rpc_routes(state: RpcState) -> axum::Router {
    axum::Router::new()
        .route("/oauth/token", axum::routing::post(token_exchange))
        .route(
            "/api/auth/websocket-ticket",
            axum::routing::post(websocket_ticket),
        )
        .route(
            "/api/auth/websocket-ticket/{use}",
            axum::routing::post(websocket_ticket_for),
        )
        .route("/ws", axum::routing::get(websocket))
        .with_state(state)
}

async fn token_exchange(
    State(state): State<RpcState>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    if fields.get("grant_type").map(String::as_str) != Some(AUTH_TOKEN_EXCHANGE_GRANT_TYPE) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "grant_type must be the OAuth token-exchange grant.",
        );
    }
    if fields.get("subject_token_type").map(String::as_str)
        != Some(AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE)
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "access-token renewal is not supported here; present an environment bootstrap token.",
        );
    }
    if fields.get("requested_token_type").map(String::as_str) != Some(AUTH_ACCESS_TOKEN_TYPE) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "requested_token_type must be an access token.",
        );
    }
    let Some(subject_token) = fields
        .get("subject_token")
        .map(String::as_str)
        .filter(|token| !js_trim(token).is_empty())
    else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "subject_token is required.",
        );
    };
    let requested_scopes = match fields.get("scope") {
        None => None,
        Some(scope) => {
            let mut scopes: Vec<AuthEnvironmentScope> = Vec::new();
            for token in scope.split(' ') {
                let Ok(scope) =
                    serde_json::from_value::<AuthEnvironmentScope>(Value::String(token.to_owned()))
                else {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_scope",
                        "the scope list contains an unknown scope.",
                    );
                };
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            if scopes.is_empty() {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_scope",
                    "the scope list is empty.",
                );
            }
            Some(scopes)
        }
    };
    match state
        .auth
        .exchange_bootstrap_token(subject_token, requested_scopes.as_deref(), now_ms())
    {
        Ok(issued) => {
            let scope = issued
                .scopes
                .iter()
                .map(|scope| scope_text(*scope))
                .collect::<Vec<_>>()
                .join(" ");
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(json!({
                    "access_token": issued.access_token,
                    "issued_token_type": AUTH_ACCESS_TOKEN_TYPE,
                    "token_type": "Bearer",
                    "expires_in": issued.expires_in_seconds,
                    "scope": scope,
                })),
            )
                .into_response()
        }
        Err(AuthError::InvalidCredential) => oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "the subject token is not a valid environment bootstrap credential.",
        ),
        Err(AuthError::ScopeNotGranted | AuthError::Encoding(_)) => oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "the requested scopes are not granted.",
        ),
    }
}

fn ticket_response(
    state: &AuthStore,
    session: &AuthSession,
    ticket_use: Option<AuthWebSocketTicketUse>,
) -> Response {
    match state.issue_ws_ticket(session, ticket_use, now_ms()) {
        Ok(issued) => {
            Json(json!({"ticket": issued.ticket, "expiresAt": issued.expires_at})).into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "server_error", "error_description": "ticket issuance failed"})),
        )
            .into_response(),
    }
}

fn ticket_with_bearer(
    state: &RpcState,
    headers: &HeaderMap,
    ticket_use: Option<AuthWebSocketTicketUse>,
) -> Response {
    let Some(token) = bearer_token(headers) else {
        return unauthorized("A bearer access token is required.");
    };
    match state.auth.authenticate_bearer(token, now_ms()) {
        Ok(session) => ticket_response(&state.auth, &session, ticket_use),
        Err(_) => unauthorized("The bearer access token is unknown or expired."),
    }
}

async fn websocket_ticket(State(state): State<RpcState>, headers: HeaderMap) -> Response {
    ticket_with_bearer(&state, &headers, None)
}

async fn websocket_ticket_for(
    State(state): State<RpcState>,
    Path(ticket_use): Path<String>,
    headers: HeaderMap,
) -> Response {
    let ticket_use = match ticket_use.as_str() {
        "rpc" => AuthWebSocketTicketUse::Rpc,
        "media" => AuthWebSocketTicketUse::Media,
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the ticket use must be `rpc` or `media`.",
            );
        }
    };
    ticket_with_bearer(&state, &headers, Some(ticket_use))
}

async fn websocket(State(state): State<RpcState>, request: axum::extract::Request) -> Response {
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let mut protocol: Option<String> = None;
    let mut ws_ticket: Option<String> = None;
    if let Some(query) = uri.query() {
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match key {
                ORCHESTRATION_PROTOCOL_QUERY_PARAM => protocol = Some(value.to_owned()),
                "wsTicket" => ws_ticket = Some(value.to_owned()),
                _ => {}
            }
        }
    }
    if protocol.as_deref() != Some(ORCHESTRATION_PROTOCOL_VERSION_TEXT) {
        return (
            StatusCode::UPGRADE_REQUIRED,
            Json(json!({
                "code": "orchestration_protocol_incompatible",
                "message": format!(
                    "Update this client to one that supports orchestration protocol {ORCHESTRATION_PROTOCOL_VERSION}."
                ),
                "orchestrationProtocolVersion": ORCHESTRATION_PROTOCOL_VERSION,
            })),
        )
            .into_response();
    }
    let session = match ws_ticket
        .as_deref()
        .filter(|ticket| !js_trim(ticket).is_empty())
    {
        Some(ticket) => state
            .auth
            .verify_ws_ticket(ticket, AuthWebSocketTicketUse::Rpc, now_ms())
            .ok(),
        None => bearer_token(&headers)
            .and_then(|token| state.auth.authenticate_bearer(token, now_ms()).ok()),
    };
    let Some(session) = session else {
        return unauthorized("The WebSocket credentials are missing or invalid.");
    };
    let Ok(ws) = WebSocketUpgrade::from_request(request, &state).await else {
        return (StatusCode::BAD_REQUEST, "expected a WebSocket upgrade").into_response();
    };
    ws.on_upgrade(move |socket| handle_socket(socket, state, session))
}

/// Adapts the frame channel into the `Stream` that `serve_session` reads.
struct FrameStream(tokio::sync::mpsc::Receiver<String>);

impl futures_util::Stream for FrameStream {
    type Item = String;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<String>> {
        self.0.poll_recv(cx)
    }
}

async fn handle_socket(socket: WebSocket, state: RpcState, session: Arc<AuthSession>) {
    let (mut sink, mut stream) = socket.split();
    let (outgoing, mut outgoing_rx) = tokio::sync::mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        while let Some(text) = outgoing_rx.recv().await {
            if sink.send(WsMessage::Text(text.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let (frames_tx, frames_rx) = tokio::sync::mpsc::channel::<String>(64);
    let reader = tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            let text = match frame {
                Ok(WsMessage::Text(text)) => text.as_str().to_owned(),
                Ok(WsMessage::Binary(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                Ok(WsMessage::Close(_)) | Err(_) => break,
                _ => continue,
            };
            if frames_tx.send(text).await.is_err() {
                break;
            }
        }
    });
    serve_session(state.router, session, FrameStream(frames_rx), outgoing).await;
    reader.abort();
    let _ = writer.await;
}
