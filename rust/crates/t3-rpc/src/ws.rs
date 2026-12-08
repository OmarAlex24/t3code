//! The axum routes of the RPC transport: token exchange, WebSocket tickets and `/ws` (lane F1-09A).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Form, FromRequest, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use t3_contracts::auth::{
    AUTH_ACCESS_TOKEN_TYPE, AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE, AUTH_TOKEN_EXCHANGE_GRANT_TYPE,
    AuthEnvironmentScope, AuthGrantScope, AuthWebSocketTicketUse,
};
use t3_contracts::environment::{
    ORCHESTRATION_PROTOCOL_QUERY_PARAM, ORCHESTRATION_PROTOCOL_VERSION,
    ORCHESTRATION_PROTOCOL_VERSION_TEXT,
};
use t3_contracts::js::js_trim;
use t3_contracts::{TrimmedNonEmptyString, WireString};
use tokio::sync::broadcast;

use crate::auth::{
    AuthError, AuthSession, AuthStore, AuthenticatedSession, is_browser_origin_allowed,
};
use crate::http_types::{
    AuthInvalidCode, AuthInvalidTag, EnvironmentAuthInvalidError, EnvironmentAuthInvalidReason,
    EnvironmentRequestInvalidError, EnvironmentRequestInvalidReason, RequestInvalidCode,
    RequestInvalidTag,
};
use crate::server::{RpcRouter, serve_session};

/// The largest WebSocket message and frame the JSON codec accepts.
const WS_LIMIT_BYTES: usize = 16 * 1024 * 1024;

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

/// A fresh 32-hex-character correlation id, like the TS span trace id.
fn trace_id() -> Result<TrimmedNonEmptyString, AuthError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| AuthError::Random(error.to_string()))?;
    let hex = bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut acc, byte| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{byte:02x}");
            acc
        });
    hex.parse::<TrimmedNonEmptyString>()
        .map_err(|error| AuthError::Encoding(error.to_string()))
}

fn credential_headers(response: &mut Response) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
}

fn server_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "").into_response()
}

/// A payload the schema cannot decode: Effect's HttpApi answers with an empty 400 body.
fn payload_decode_failure() -> Response {
    let mut response = (StatusCode::BAD_REQUEST, "").into_response();
    credential_headers(&mut response);
    response
}

fn auth_invalid(reason: EnvironmentAuthInvalidReason, dpop_challenge: bool) -> Response {
    let Ok(trace_id) = trace_id() else {
        return server_error();
    };
    let body = Json(EnvironmentAuthInvalidError {
        tag: AuthInvalidTag::Tag,
        code: AuthInvalidCode::AuthInvalid,
        reason,
        dpop_failure_reason: None,
        trace_id,
    });
    let mut response = (StatusCode::UNAUTHORIZED, body).into_response();
    if dpop_challenge {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("DPoP"),
        );
    }
    credential_headers(&mut response);
    response
}

fn request_invalid(reason: EnvironmentRequestInvalidReason) -> Response {
    let Ok(trace_id) = trace_id() else {
        return server_error();
    };
    let body = Json(EnvironmentRequestInvalidError {
        tag: RequestInvalidTag::Tag,
        code: RequestInvalidCode::InvalidRequest,
        reason,
        trace_id,
    });
    let mut response = (StatusCode::BAD_REQUEST, body).into_response();
    credential_headers(&mut response);
    response
}

/// True when `value` starts with `scheme`, matched case-insensitively like `/^scheme/i`.
fn has_scheme_prefix(value: &str, scheme: &str) -> bool {
    value.len() >= scheme.len()
        && value
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
}

/// True when the `Authorization` header carries a `DPoP ` scheme, any case.
fn dpop_scheme(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| has_scheme_prefix(value, "DPoP "))
}

/// The token an `Authorization: Bearer` header carries; the scheme matches in any case.
#[must_use]
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .filter(|value| has_scheme_prefix(value, "Bearer "))
        .and_then(|value| value.get(7..))
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

/// The value the `Cookie` header carries for `cookie_name`, when it carries one.
///
/// Multiple `Cookie` headers are accepted, the way browsers and proxies send them.
pub fn cookie_value(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for pair in value.split(';') {
            let mut pair = pair.splitn(2, '=');
            let (Some(name), Some(token)) = (pair.next(), pair.next()) else {
                continue;
            };
            let token = token.trim();
            if name.trim() == cookie_name && !token.is_empty() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

/// How a request's credential verified, read in TS `selectRequestCredential` order.
pub enum RequestAuth {
    /// The credential names a live session.
    Authenticated(AuthenticatedSession),
    /// No credential at all.
    Missing,
    /// An unknown or expired credential, or a cookie a disallowed browser origin presented.
    Invalid,
    /// A `DPoP` credential, which this server cannot verify.
    Dpop,
}

/// TS `authenticateRequest`: the session cookie, then `Bearer`, then `DPoP`, then the legacy
/// cookie. Cookies span ports and sites, so a cookie credential counts only from the app's own
/// origin (TS `isBrowserOriginAllowed`).
#[must_use]
pub fn authenticate_request(auth: &AuthStore, headers: &HeaderMap, now_ms: i64) -> RequestAuth {
    let policy = auth.browser_policy();
    let (token, from_cookie) = if let Some(token) = cookie_value(headers, &policy.cookie_name) {
        (token, true)
    } else if let Some(token) = bearer_token(headers) {
        (token.to_owned(), false)
    } else if dpop_scheme(headers) {
        return RequestAuth::Dpop;
    } else if let Some(token) = policy
        .legacy_cookie_name
        .as_deref()
        .and_then(|name| cookie_value(headers, name))
    {
        (token, true)
    } else {
        return RequestAuth::Missing;
    };
    if from_cookie && !is_browser_origin_allowed(headers, &policy.trusted_origins) {
        return RequestAuth::Invalid;
    }
    let verified = if from_cookie {
        auth.authenticate_cookie(&token, now_ms)
    } else {
        auth.authenticate_bearer_details(&token, now_ms)
    };
    verified.map_or(RequestAuth::Invalid, RequestAuth::Authenticated)
}

/// Runs `work` against the store on the blocking pool, because the session repository may hold
/// a SQLite connection mutex; `None` only when the blocking task panicked.
pub async fn with_auth_blocking<T: Send + 'static>(
    auth: &Arc<AuthStore>,
    work: impl FnOnce(&AuthStore) -> T + Send + 'static,
) -> Option<T> {
    let auth = Arc::clone(auth);
    tokio::task::spawn_blocking(move || work(&auth)).await.ok()
}

/// TS `OAUTH_SCOPE_TOKEN`: printable ASCII without the space and the double quote.
fn is_oauth_scope_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|char| matches!(char, '\u{21}' | '\u{23}'..='\u{5b}' | '\u{5d}'..='\u{7e}'))
}

/// `parseOAuthScope` filtered to the grant scopes, in TS order; `None` for an unparsable list.
fn parse_grant_scopes(scope: &str) -> Option<Vec<AuthEnvironmentScope>> {
    if scope.is_empty() {
        return None;
    }
    let mut scopes: Vec<AuthEnvironmentScope> = Vec::new();
    for token in scope.split(' ') {
        if !is_oauth_scope_token(token) {
            return None;
        }
        // A grant scope is an environment scope minus `review:write`, so the same text decodes.
        if serde_json::from_value::<AuthGrantScope>(Value::String(token.to_owned())).is_err() {
            continue;
        }
        let Ok(scope) =
            serde_json::from_value::<AuthEnvironmentScope>(Value::String(token.to_owned()))
        else {
            continue;
        };
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    Some(scopes)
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
        return payload_decode_failure();
    }
    let subject_token_type = match fields.get("subject_token_type").map(String::as_str) {
        Some(AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE) => AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE,
        Some(AUTH_ACCESS_TOKEN_TYPE) => AUTH_ACCESS_TOKEN_TYPE,
        _ => return payload_decode_failure(),
    };
    if fields.get("requested_token_type").map(String::as_str) != Some(AUTH_ACCESS_TOKEN_TYPE) {
        return payload_decode_failure();
    }
    let Some(subject_token) = fields
        .get("subject_token")
        .map(String::as_str)
        .and_then(|token| token.parse::<TrimmedNonEmptyString>().ok())
    else {
        return payload_decode_failure();
    };
    let requested_scopes = match fields.get("scope") {
        None => None,
        Some(scope) => match scope
            .parse::<TrimmedNonEmptyString>()
            .ok()
            .and_then(|scope| parse_grant_scopes(scope.as_str()))
        {
            Some(scopes) if !scopes.is_empty() => Some(scopes),
            _ => return request_invalid(EnvironmentRequestInvalidReason::InvalidScope),
        },
    };
    if subject_token_type == AUTH_ACCESS_TOKEN_TYPE {
        // Access-token renewal needs a DPoP proof this server does not check here.
        if requested_scopes.is_some() {
            return request_invalid(EnvironmentRequestInvalidReason::InvalidScope);
        }
        return auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential, true);
    }
    let exchanged = with_auth_blocking(&state.auth, move |auth| {
        auth.exchange_bootstrap_token(
            subject_token.as_str(),
            requested_scopes.as_deref(),
            now_ms(),
        )
    })
    .await;
    let Some(exchanged) = exchanged else {
        return server_error();
    };
    match exchanged {
        Ok(issued) => {
            let scope = issued
                .scopes
                .iter()
                .map(|scope| scope_text(*scope))
                .collect::<Vec<_>>()
                .join(" ");
            let mut response = (Json(json!({
                "access_token": issued.access_token,
                "issued_token_type": AUTH_ACCESS_TOKEN_TYPE,
                "token_type": "Bearer",
                "expires_in": issued.expires_in_seconds,
                "scope": scope,
            })),)
                .into_response();
            credential_headers(&mut response);
            response
        }
        Err(AuthError::InvalidCredential) => {
            auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential, false)
        }
        Err(AuthError::ScopeNotGranted) => {
            request_invalid(EnvironmentRequestInvalidReason::ScopeNotGranted)
        }
        Err(_) => server_error(),
    }
}

fn ticket_response(
    state: &AuthStore,
    session: &AuthSession,
    ticket_use: Option<AuthWebSocketTicketUse>,
) -> Response {
    let mut response = match state.issue_ws_ticket(session, ticket_use, now_ms()) {
        Ok(issued) => {
            Json(json!({"ticket": issued.ticket, "expiresAt": issued.expires_at})).into_response()
        }
        Err(_) => return server_error(),
    };
    credential_headers(&mut response);
    response
}

/// Mints a WebSocket ticket for the request's credential, on the blocking pool.
async fn ticket_for_request(
    state: &RpcState,
    headers: HeaderMap,
    ticket_use: Option<AuthWebSocketTicketUse>,
) -> Response {
    with_auth_blocking(&state.auth, move |auth| {
        match authenticate_request(auth, &headers, now_ms()) {
            RequestAuth::Authenticated(authenticated) => {
                ticket_response(auth, &authenticated.session, ticket_use)
            }
            RequestAuth::Missing => {
                auth_invalid(EnvironmentAuthInvalidReason::MissingCredential, false)
            }
            RequestAuth::Invalid => {
                auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential, false)
            }
            // No DPoP proof verifier here, so a DPoP credential fails closed.
            RequestAuth::Dpop => {
                auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential, true)
            }
        }
    })
    .await
    .unwrap_or_else(server_error)
}

async fn websocket_ticket(State(state): State<RpcState>, headers: HeaderMap) -> Response {
    ticket_for_request(&state, headers, None).await
}

async fn websocket_ticket_for(
    State(state): State<RpcState>,
    Path(ticket_use): Path<String>,
    headers: HeaderMap,
) -> Response {
    let ticket_use = match ticket_use.as_str() {
        "rpc" => AuthWebSocketTicketUse::Rpc,
        "media" => AuthWebSocketTicketUse::Media,
        _ => return payload_decode_failure(),
    };
    ticket_for_request(&state, headers, Some(ticket_use)).await
}

async fn websocket(State(state): State<RpcState>, request: axum::extract::Request) -> Response {
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    // `Query` percent-decodes the ticket, which the base64url claims may contain.
    let query = Query::<HashMap<String, String>>::try_from_uri(&uri)
        .map(|query| query.0)
        .unwrap_or_default();
    let protocol = query
        .get(ORCHESTRATION_PROTOCOL_QUERY_PARAM)
        .map(String::as_str);
    if protocol != Some(ORCHESTRATION_PROTOCOL_VERSION_TEXT) {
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
    let ws_ticket = query
        .get("wsTicket")
        .filter(|ticket| !js_trim(ticket).is_empty())
        .cloned();
    let verified = with_auth_blocking(&state.auth, move |auth| {
        if let Some(ticket) = ws_ticket {
            return auth
                .verify_ws_ticket(&ticket, AuthWebSocketTicketUse::Rpc, now_ms())
                .map_err(|_| auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential, false));
        }
        match authenticate_request(auth, &headers, now_ms()) {
            RequestAuth::Authenticated(authenticated) => Ok(authenticated.session),
            RequestAuth::Missing => Err(auth_invalid(
                EnvironmentAuthInvalidReason::MissingCredential,
                false,
            )),
            RequestAuth::Invalid => Err(auth_invalid(
                EnvironmentAuthInvalidReason::InvalidCredential,
                false,
            )),
            // No DPoP proof verifier here, so a DPoP credential fails closed.
            RequestAuth::Dpop => Err(auth_invalid(
                EnvironmentAuthInvalidReason::InvalidCredential,
                true,
            )),
        }
    })
    .await;
    let session = match verified {
        Some(Ok(session)) => session,
        Some(Err(response)) => return response,
        None => return server_error(),
    };
    let Ok(ws) = WebSocketUpgrade::from_request(request, &state).await else {
        return (StatusCode::BAD_REQUEST, "expected a WebSocket upgrade").into_response();
    };
    let ws = ws
        .max_message_size(WS_LIMIT_BYTES)
        .max_frame_size(WS_LIMIT_BYTES);
    // Subscribe before the upgrade so a revocation during the handshake is not missed.
    let invalidations = state.auth.subscribe_invalidations();
    ws.on_upgrade(move |socket| handle_socket(socket, state, session, invalidations))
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

/// Returns when this socket's session is revoked or replaced; a lagged subscriber re-reads.
async fn await_invalidation(
    auth: &AuthStore,
    mut invalidations: broadcast::Receiver<String>,
    session_id: &str,
) {
    loop {
        match invalidations.recv().await {
            Ok(revoked) if revoked == session_id => return,
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if !auth.is_session_active(session_id, now_ms()) {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Returns once the session's expiry has passed.
async fn await_expiry(expires_at_ms: i64) {
    let remaining = u64::try_from(expires_at_ms.saturating_sub(now_ms())).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(remaining)).await;
}

async fn handle_socket(
    socket: WebSocket,
    state: RpcState,
    session: Arc<AuthSession>,
    invalidations: broadcast::Receiver<String>,
) {
    let session_id = session.session_id.clone();
    let expires_at_ms = session.expires_at_ms;
    let (mut sink, mut stream) = socket.split();
    if !state.auth.is_session_active(&session_id, now_ms()) {
        // The session died before the handshake finished: answer and close right away.
        drop(stream);
        let _ = sink.close().await;
        return;
    }
    let _ = state.auth.mark_connected(&session_id, now_ms());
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
                // The JSON codec is text-only: a binary frame ends the connection.
                Ok(WsMessage::Text(text)) => text.as_str().to_owned(),
                Ok(_) | Err(_) => break,
            };
            if frames_tx.send(text).await.is_err() {
                break;
            }
        }
    });
    let session_for_task = Arc::clone(&session);
    tokio::select! {
        () = serve_session(
            Arc::clone(&state.router),
            session_for_task,
            FrameStream(frames_rx),
            outgoing,
        ) => {}
        () = await_invalidation(&state.auth, invalidations, &session_id) => {}
        () = await_expiry(expires_at_ms) => {}
    }
    reader.abort();
    let _ = writer.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthConfig, BrowserPolicy, SESSION_COOKIE_NAME};

    fn cookie_headers(pairs: &[(&'static str, String)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                *name,
                header::HeaderValue::from_str(value).expect("header value"),
            );
        }
        headers
    }

    #[test]
    fn cookies_count_only_from_allowed_origins_and_win_over_bearer() {
        let store = AuthStore::new(AuthConfig {
            desktop_bootstrap_token: Some("fixed".to_owned()),
            desktop_bootstrap_secret: None,
        })
        .expect("store")
        .with_browser_policy(BrowserPolicy {
            cookie_name: "t3_session_3773_abc".to_owned(),
            ..BrowserPolicy::default()
        });
        let link = store
            .issue_pairing_credential(
                &[AuthEnvironmentScope::OrchestrationRead],
                60_000,
                None,
                crate::auth::ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("link");
        let browser = store
            .create_browser_session(&link.credential, now_ms())
            .expect("browser session");
        let cookie = format!("t3_session_3773_abc={}", browser.access_token);
        let same_origin = cookie_headers(&[
            ("cookie", cookie.clone()),
            ("origin", "http://127.0.0.1:3773".to_owned()),
            ("host", "127.0.0.1:3773".to_owned()),
        ]);
        assert!(matches!(
            authenticate_request(&store, &same_origin, now_ms()),
            RequestAuth::Authenticated(_)
        ));
        let cross_site = cookie_headers(&[
            ("cookie", cookie.clone()),
            ("origin", "https://evil.example".to_owned()),
            ("sec-fetch-site", "cross-site".to_owned()),
            ("host", "127.0.0.1:3773".to_owned()),
        ]);
        assert!(matches!(
            authenticate_request(&store, &cross_site, now_ms()),
            RequestAuth::Invalid
        ));
        // The old fixed name is no longer this server's cookie.
        let stale_name = cookie_headers(&[(
            "cookie",
            format!("{SESSION_COOKIE_NAME}={}", browser.access_token),
        )]);
        assert!(matches!(
            authenticate_request(&store, &stale_name, now_ms()),
            RequestAuth::Missing
        ));
        // Bearer requests are not browser requests, so an Origin never blocks them.
        let desktop = store
            .exchange_bootstrap_token("fixed", None, now_ms())
            .expect("desktop token");
        let bearer = cookie_headers(&[
            ("authorization", format!("Bearer {}", desktop.access_token)),
            ("origin", "https://evil.example".to_owned()),
        ]);
        assert!(matches!(
            authenticate_request(&store, &bearer, now_ms()),
            RequestAuth::Authenticated(_)
        ));
        let dpop = cookie_headers(&[("authorization", "DPoP abc".to_owned())]);
        assert!(matches!(
            authenticate_request(&store, &dpop, now_ms()),
            RequestAuth::Dpop
        ));
    }

    #[test]
    fn cookie_value_reads_the_named_pair_across_headers() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            "other=1; t3_session=abc.def".parse().expect("cookie"),
        );
        assert_eq!(
            cookie_value(&headers, SESSION_COOKIE_NAME).as_deref(),
            Some("abc.def"),
            "case the named cookie"
        );
        assert_eq!(
            cookie_value(&headers, "missing"),
            None,
            "case an unnamed cookie"
        );
        let mut spaced = HeaderMap::new();
        spaced.append(
            header::COOKIE,
            "t3_session = spaced.token ".parse().expect("cookie"),
        );
        assert_eq!(
            cookie_value(&spaced, SESSION_COOKIE_NAME).as_deref(),
            Some("spaced.token"),
            "case the trimmed value"
        );
        let mut empty = HeaderMap::new();
        empty.append(header::COOKIE, "t3_session=".parse().expect("cookie"));
        assert_eq!(
            cookie_value(&empty, SESSION_COOKIE_NAME),
            None,
            "case the empty value"
        );
    }
}
