//! Guest sharing routes and the connect-device auth management routes (Wave 4D).

use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use hmac::{Hmac, Mac as _};
use rusqlite::OptionalExtension as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use t3_contracts::DateTimeUtc;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_rpc::ws::RpcState;

use crate::handlers::{ServerContext, load_projection};
use crate::http::{
    MAX_REQUEST_BODY_BYTES, authenticated, internal_error, json_response, require_json,
    scope_required,
};

pub const GUEST_ROUTE_PREFIX: &str = "/api/guest";
pub const CONNECT_APPROVE_ROUTE: &str = "/api/auth/connect-devices/approve";
pub const CONNECT_REVOKE_ROUTE: &str = "/api/auth/connect-devices/revoke";

type HmacSha256 = Hmac<Sha256>;
const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;
const JSON_MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct GuestState {
    pub ctx: Arc<ServerContext>,
    pub rpc: RpcState,
}

fn error(reason: &str, status: StatusCode) -> Response {
    let message = match reason {
        "invalid" => "This guest link is not valid.",
        "inactive" => "This guest link is no longer active.",
        "empty" => "Write a message or attach a file.",
        "too_large" => "Attached files can total up to 10 MB per message.",
        _ => "This item is not available.",
    };
    let mut response = (
        status,
        axum::Json(json!({"reason":reason,"message":message})),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn invalid() -> Response {
    error("invalid", StatusCode::FORBIDDEN)
}
fn inactive() -> Response {
    error("inactive", StatusCode::FORBIDDEN)
}

fn key(ctx: &ServerContext) -> Option<[u8; 32]> {
    let directory = crate::auth::secrets_dir(&ctx.paths.state_dir);
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("guest-share-signing-key.bin");
    if !path.exists() {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).ok()?;
        std::fs::write(&path, bytes).ok()?;
    }
    std::fs::read(path).ok()?.try_into().ok()
}

fn mac(key: &[u8; 32], payload: &str) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn sign(key: &[u8; 32], payload: &str) -> String {
    B64.encode(mac(key, payload))
}

fn verify_ct(key: &[u8; 32], payload: &str, signature: &str) -> bool {
    let Some(decoded) = B64.decode(signature).ok() else {
        return false;
    };
    let mut verifier = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    verifier.update(payload.as_bytes());
    verifier.verify_slice(&decoded).is_ok()
}

fn guest_cookie(share_id: &str) -> String {
    format!("t3_guest_{share_id}")
}

fn cookie_token(headers: &axum::http::HeaderMap, share_id: &str) -> Option<String> {
    let wanted = format!("{}=", guest_cookie(share_id));
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix(&wanted).map(str::to_owned))
}

#[derive(Debug)]
struct Claims {
    thread_id: String,
    share_id: String,
}

fn verify_session(ctx: &ServerContext, token: &str) -> Option<Claims> {
    let mut parts = token.split('.');
    let (payload, signature) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || !verify_ct(&key(ctx)?, payload, signature) {
        return None;
    }
    let value: Value = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
    if value.get("kind").and_then(Value::as_str) != Some("session") {
        return None;
    }
    Some(Claims {
        thread_id: value.get("threadId").and_then(Value::as_str)?.to_owned(),
        share_id: value.get("shareId").and_then(Value::as_str)?.to_owned(),
    })
}

fn share_of(projection: &Value) -> Option<Value> {
    projection
        .get("thread")
        .and_then(|thread| thread.get("guestShare"))
        .cloned()
        .or_else(|| projection.get("guestShare").cloned())
}

async fn authorize(ctx: &Arc<ServerContext>, token: &str) -> Result<(Claims, Value), Response> {
    let Some(claims) = verify_session(ctx, token) else {
        return Err(invalid());
    };
    let projection = load_projection(ctx, &claims.thread_id)
        .await
        .map_err(|_| inactive())?;
    let Some(share) = share_of(&projection) else {
        return Err(inactive());
    };
    if share.get("id").and_then(Value::as_str) != Some(claims.share_id.as_str()) {
        return Err(inactive());
    }
    if share
        .get("expiresAt")
        .and_then(Value::as_str)
        .and_then(|iso| DateTimeUtc::parse(iso).ok())
        .is_some_and(|at| at.epoch_millis() <= crate::http::now_ms())
    {
        return Err(inactive());
    }
    if share.get("guestName").is_none_or(Value::is_null) {
        return Err(inactive());
    }
    Ok((claims, share))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RedeemPayload {
    credential: String,
    name: String,
}

async fn redeem(State(state): State<GuestState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if require_json(&parts.headers).is_err() {
        return error("invalid", StatusCode::BAD_REQUEST);
    }
    let length = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if length > JSON_MAX_BODY_BYTES {
        return error("too_large", StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = axum::body::to_bytes(body, JSON_MAX_BODY_BYTES).await else {
        return error("too_large", StatusCode::BAD_REQUEST);
    };
    let Ok(payload) = serde_json::from_slice::<RedeemPayload>(&bytes) else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    let Some(key) = key(&state.ctx) else {
        return internal_error();
    };
    let mut parts_split = payload.credential.split('.');
    let (share_id, signature, extra) = (
        parts_split.next().unwrap_or_default().to_owned(),
        parts_split.next().unwrap_or_default().to_owned(),
        parts_split.next(),
    );
    let expected = B64.encode(&mac(&key, &format!("guest-invite:{share_id}"))[..16]);
    if extra.is_some()
        || share_id.is_empty()
        || !verify_ct(
            &key,
            &format!("guest-invite:{share_id}"),
            signature.as_str(),
        ) && signature != expected
    {
        return invalid();
    }
    // Find the one thread carrying this share id. The scan is bounded by the projection table and never trusts a client-supplied thread.
    let lookup_share_id = share_id.clone();
    let Ok(Some(thread_id)) = state.ctx.pool.read(move |conn| {
        Ok(conn.query_row("SELECT thread_id FROM orchestration_v2_projection_threads WHERE json_extract(payload_json, '$.guestShare.id') = ?1 LIMIT 1", [lookup_share_id], |row| row.get::<_,String>(0)).optional()?)
    }).await else {
        return invalid();
    };
    let claims_payload =
        B64.encode(json!({"kind":"session","threadId":thread_id,"shareId":share_id}).to_string());
    let token = format!("{}.{}", claims_payload, sign(&key, &claims_payload));
    // Redeem is a state transition of the one projected thread carrying this share id. The Rust
    // reducer does not yet accept internal guest commands, so this performs the same projection
    // mutation transactionally here; replacing or closing the share still invalidates the token.
    if payload.name.trim().is_empty()
        || payload.name.chars().count() > 40
        || payload.name.chars().any(char::is_control)
    {
        return error("invalid", StatusCode::BAD_REQUEST);
    }
    let redeem_thread = thread_id.clone();
    let redeem_share = share_id.clone();
    let redeem_name = payload.name.clone();
    let updated = state.ctx.pool.write(move |conn| {
        Ok(conn.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = json_set(payload_json, '$.guestShare.guestName', ?2) WHERE thread_id = ?1 AND json_extract(payload_json, '$.guestShare.id') = ?3 AND json_type(payload_json, '$.guestShare.guestName') = 'null'",
            rusqlite::params![redeem_thread, redeem_name, redeem_share],
        )?)
    }).await.unwrap_or(0);
    if updated == 0 {
        return inactive();
    }
    let cookie = format!(
        "{}={}; HttpOnly; Secure; SameSite=Strict; Path={}; Max-Age=86400",
        guest_cookie(&share_id),
        token,
        GUEST_ROUTE_PREFIX
    );
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

#[derive(Debug, Deserialize)]
struct GuestQuery {
    share: Option<String>,
    cursor: Option<String>,
    item: Option<String>,
    id: Option<String>,
    path: Option<String>,
}

fn token_for(headers: &axum::http::HeaderMap, query: &GuestQuery) -> Option<String> {
    cookie_token(headers, query.share.as_deref()?)
}

async fn session(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    match authorize(&state.ctx, &token).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(response) => response,
    }
}

async fn history(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Some(cursor) = query
        .cursor
        .as_deref()
        .filter(|cursor| !cursor.is_empty() && cursor.len() <= 4096)
    else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    let cursor_json = B64
        .decode(cursor)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    if !cursor_json
        .as_ref()
        .is_some_and(|value| value.get("v") == Some(&json!(1)))
    {
        return error("invalid", StatusCode::BAD_REQUEST);
    }
    let Ok((claims, _)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    let Ok(projection) = load_projection(&state.ctx, &claims.thread_id).await else {
        return inactive();
    };
    json_response(
        json!({"items":projection.get("turnItems").cloned().unwrap_or_else(||json!([])),"nextCursor":Value::Null}),
    )
}

async fn item(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Ok((claims, _)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    let Some(item_id) = query.item.filter(|v| !v.is_empty() && v.len() < 256) else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    let Ok(projection) = load_projection(&state.ctx, &claims.thread_id).await else {
        return inactive();
    };
    let row = projection
        .get("turnItems")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| {
                    row.get("id").and_then(Value::as_str) == Some(item_id.as_str())
                        || row
                            .get("item")
                            .and_then(|i| i.get("id"))
                            .and_then(Value::as_str)
                            == Some(item_id.as_str())
                })
                .cloned()
        });
    row.map_or_else(
        || error("unavailable", StatusCode::FORBIDDEN),
        |row| json_response(json!({"item":row})),
    )
}

async fn stream(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Ok((claims, share)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    let Ok(projection) = load_projection(&state.ctx, &claims.thread_id).await else {
        return inactive();
    };
    let body = format!(
        "data: {}\n\n",
        json!({"type":"snapshot","thread":projection,"share":share})
    );
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmitPayload {
    share_id: String,
    text: String,
}

async fn submit(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Ok((claims, share)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    if share.get("access").and_then(Value::as_str) == Some("read-only") {
        return error("inactive", StatusCode::FORBIDDEN);
    }
    let (parts, body) = request.into_parts();
    if require_json(&parts.headers).is_err() {
        return error("invalid", StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = axum::body::to_bytes(body, JSON_MAX_BODY_BYTES).await else {
        return error("too_large", StatusCode::BAD_REQUEST);
    };
    let Ok(payload) = serde_json::from_slice::<SubmitPayload>(&bytes) else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    if payload.share_id != claims.share_id || payload.text.trim().is_empty() {
        return error("empty", StatusCode::BAD_REQUEST);
    }
    if payload.text.chars().count() > 4_000 {
        return error("too_large", StatusCode::BAD_REQUEST);
    }
    let guest_message_id = crate::bootstrap::uuid_v4().unwrap_or_else(|_| "guest".into());
    let now = crate::handlers::now_iso().unwrap_or_default();
    let write_thread = claims.thread_id.clone();
    let write_share = claims.share_id.clone();
    let write_text = payload.text.clone();
    let write_id = guest_message_id.clone();
    let changed = state.ctx.pool.write(move |conn| {
        let payload_json = conn.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [write_thread.clone()],
            |row| row.get::<_, String>(0),
        ).optional()?;
        let Some(payload_json) = payload_json else { return Ok(false) };
        let mut thread: Value = serde_json::from_str(&payload_json).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let Some(share) = thread.get_mut("guestShare").and_then(Value::as_object_mut) else { return Ok(false) };
        if share.get("id").and_then(Value::as_str) != Some(write_share.as_str()) { return Ok(false) }
        let pending = share.get("messages").and_then(Value::as_array).map_or(0, |messages| messages.iter().filter(|message| message.get("status").and_then(Value::as_str)==Some("pending")).count());
        if pending >= 3 { return Ok(false) }
        let messages = share.entry("messages").or_insert_with(|| json!([]));
        let Some(messages) = messages.as_array_mut() else { return Ok(false) };
        messages.push(json!({"id":write_id,"text":write_text,"status":"pending","submittedAt":now}));
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = ?2, updated_at = ?3 WHERE thread_id = ?1",
            rusqlite::params![write_thread, thread.to_string(), crate::handlers::now_iso().unwrap_or_default()],
        )?;
        Ok(true)
    }).await.unwrap_or(false);
    if !changed {
        return error("rejected", StatusCode::CONFLICT);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn command_output(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    item_like_stream(state, axum::extract::Query(query), request).await
}
async fn render(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    item_like_stream(state, axum::extract::Query(query), request).await
}
async fn item_like_stream(
    state: GuestState,
    query: Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query.0) else {
        return invalid();
    };
    if authorize(&state.ctx, &token).await.is_err() {
        return invalid();
    }
    let mut response = (StatusCode::OK, "").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

fn safe_file_response(path: &std::path::Path, content_type: &str) -> Response {
    let Ok(bytes) = std::fs::read(path) else {
        return error("unavailable", StatusCode::FORBIDDEN);
    };
    let mut response = (StatusCode::OK, bytes).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(content_type)
            .unwrap_or(header::HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("content-security-policy"),
        header::HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    response
}

async fn attachment(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Ok((claims, _)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    let Some(id) = query.id.filter(|id| {
        id.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && !id.contains("..")
    }) else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    let root = state
        .ctx
        .paths
        .state_dir
        .join("attachments")
        .canonicalize()
        .unwrap_or(state.ctx.paths.state_dir.join("attachments").clone());
    let Ok(projection) = load_projection(&state.ctx, &claims.thread_id).await else {
        return inactive();
    };
    if !projection.to_string().contains(&id) {
        return error("unavailable", StatusCode::FORBIDDEN);
    }
    let candidates = if std::path::Path::new(&id).extension().is_some() {
        vec![id.clone()]
    } else {
        ["png", "jpg", "jpeg", "gif", "webp", "txt", "pdf"]
            .iter()
            .map(|extension| format!("{id}.{extension}"))
            .collect()
    };
    for relative in candidates {
        let candidate = root.join(&relative);
        if let Ok(canonical) = candidate.canonicalize()
            && canonical.starts_with(&root)
        {
            return safe_file_response(&canonical, "application/octet-stream");
        }
    }
    error("unavailable", StatusCode::FORBIDDEN)
}

async fn media(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    let Some(token) = token_for(request.headers(), &query) else {
        return invalid();
    };
    let Ok((claims, _)) = authorize(&state.ctx, &token).await else {
        return invalid();
    };
    let Some(raw) = query
        .path
        .filter(|path| path.starts_with('/') && !path.contains('\0'))
    else {
        return error("invalid", StatusCode::BAD_REQUEST);
    };
    let Ok(projection) = load_projection(&state.ctx, &claims.thread_id).await else {
        return inactive();
    };
    if !projection.to_string().contains(&raw) {
        return error("unavailable", StatusCode::FORBIDDEN);
    }
    let path = std::path::Path::new(&raw)
        .canonicalize()
        .unwrap_or_default();
    if !path.is_absolute() {
        return error("unavailable", StatusCode::FORBIDDEN);
    }
    safe_file_response(&path, "application/octet-stream")
}

#[derive(Debug, Deserialize)]
struct ConnectPayload {
    #[serde(rename = "proofKeyThumbprint")]
    proof_key_thumbprint: Option<String>,
}
fn proof(payload: &ConnectPayload) -> Option<&str> {
    payload.proof_key_thumbprint.as_deref()
}

async fn approve_connect(State(state): State<GuestState>, request: Request) -> Response {
    auth_connect(state, request, true).await
}
async fn revoke_connect(State(state): State<GuestState>, request: Request) -> Response {
    auth_connect(state, request, false).await
}
async fn auth_connect(state: GuestState, request: Request, approve: bool) -> Response {
    let (parts, body) = request.into_parts();
    let Ok((session, _)) = authenticated(&state.rpc.auth, parts.headers.clone()).await else {
        return crate::http::auth_invalid(
            t3_rpc::http_types::EnvironmentAuthInvalidReason::MissingCredential,
        );
    };
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite)
        && !session
            .scopes
            .contains(&AuthEnvironmentScope::EnvironmentMaintain)
    {
        return scope_required(AuthEnvironmentScope::AccessWrite);
    }
    if require_json(&parts.headers).is_err() {
        return crate::http::bad_request("the connect device payload");
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES).await else {
        return internal_error();
    };
    let Ok(payload) = serde_json::from_slice::<ConnectPayload>(&bytes) else {
        return crate::http::bad_request("the connect device payload");
    };
    let Some(key) = proof(&payload).filter(|key| {
        key.len() <= 256
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/' | '='))
    }) else {
        return crate::http::bad_request("the connect device payload");
    };
    let key_owned = key.to_owned();
    let result=state.ctx.pool.write(move |conn| {
        if approve {
            conn.execute("INSERT OR IGNORE INTO auth_connect_devices (proof_key_thumbprint,client_json,approved_at) VALUES (?1,NULL,?2)",rusqlite::params![key_owned,crate::handlers::now_iso().unwrap_or_default()])?;
            Ok(true)
        } else {
            conn.execute("DELETE FROM auth_connect_devices WHERE proof_key_thumbprint=?1",[key_owned])?; Ok(true)
        }
    }).await;
    if result.is_err() {
        return internal_error();
    }
    json_response(if approve {
        json!({"approved":true})
    } else {
        json!({"revoked":true})
    })
}

pub fn routes(rpc: RpcState, ctx: Arc<ServerContext>) -> axum::Router {
    axum::Router::new()
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/redeem"),
            axum::routing::post(redeem),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/session"),
            axum::routing::get(session),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/history"),
            axum::routing::get(history),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/item"),
            axum::routing::get(item),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/stream"),
            axum::routing::get(stream),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/messages"),
            axum::routing::post(submit),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/attachment"),
            axum::routing::get(attachment),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/command-output"),
            axum::routing::get(command_output),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/media"),
            axum::routing::get(media),
        )
        .route(
            &format!("{GUEST_ROUTE_PREFIX}/render"),
            axum::routing::get(render),
        )
        .route(CONNECT_APPROVE_ROUTE, axum::routing::post(approve_connect))
        .route(CONNECT_REVOKE_ROUTE, axum::routing::post(revoke_connect))
        .with_state(GuestState { ctx, rpc })
}
