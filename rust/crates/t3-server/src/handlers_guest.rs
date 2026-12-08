//! Guest sharing routes and the connect-device auth management routes (Wave 4D).
//!
//! Mirrors `apps/server/src/guest/{http,GuestShareService,guestAttachments}.ts`: every guest read
//! re-checks the live share, a guest never sees a file change's text, and a guest can load only
//! an attachment of the shared thread or an image an agent reply in it shows.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use hmac::{Hmac, Mac as _};
use rusqlite::OptionalExtension as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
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
const SIGNING_KEY_FILE: &str = "guest-share-signing-key.bin";
const INVITE_SIGNATURE_BYTES: usize = 16;
const SESSION_SIGNATURE_BYTES: usize = 32;
const JSON_MAX_BODY_BYTES: usize = 64 * 1024;
const GUEST_NAME_MAX_LENGTH: usize = 40;
const GUEST_MESSAGE_MAX_LENGTH: usize = 4_000;
const GUEST_PENDING_MESSAGE_LIMIT: usize = 3;
const GUEST_MESSAGE_MAX_ATTACHMENTS: usize = 4;
const GUEST_MESSAGE_MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const GUEST_PENDING_ATTACHMENT_BYTES_LIMIT: u64 = 20 * 1024 * 1024;
/// TS `UPLOAD_LIMITS`: the files plus room for the two text fields and part headers.
const MULTIPART_MAX_BODY_BYTES: usize = GUEST_MESSAGE_MAX_ATTACHMENT_BYTES + 64 * 1024;
const MULTIPART_MAX_PARTS: usize = GUEST_MESSAGE_MAX_ATTACHMENTS + 4;
const SESSION_MAX_AGE_SECONDS: u64 = 24 * 60 * 60;
/// Bytes of a file the signature check reads (TS `GUEST_UPLOAD_HEADER_BYTES`).
const SIGNATURE_HEADER_BYTES: usize = 12;
const MEDIA_MAX_BYTES: u64 = 64 * 1024 * 1024;
const NO_STORE: header::HeaderValue = header::HeaderValue::from_static("no-store");
/// A file never runs as a page on this origin, whatever its bytes.
const FILE_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";
/// The asset route's HTML policy: an opaque origin, so the page's scripts can never send the
/// guest cookie or call these routes as the guest.
const RENDER_CONTENT_SECURITY_POLICY: &str =
    "sandbox allow-scripts allow-forms allow-popups allow-downloads";
/// TS `ATTACHMENT_FILENAME_EXTENSIONS`, in its lookup order.
const ATTACHMENT_FILENAME_EXTENSIONS: [&str; 13] = [
    ".avif", ".bmp", ".gif", ".heic", ".heif", ".ico", ".jpeg", ".jpg", ".png", ".svg", ".tiff",
    ".webp", ".bin",
];
const T3_MCP_SERVER_ALIASES: [&str; 5] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

/// TS `ATTACHMENT_ID_PATTERN`: `<thread segment>-<uuid>[-<extension>]`, case-insensitive.
static ATTACHMENT_ID: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        "(?i)^([a-z0-9_]+(?:-[a-z0-9_]+)*)-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-([a-z0-9]{1,10}))?$",
    )
    .expect("the attachment id pattern compiles")
});
/// Markdown image destinations (`![alt](dest "title")`, `![alt](<dest>)`) and HTML `<img src>`.
static MARKDOWN_IMAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"!\[[^\]]*\]\(\s*(?:<([^>\n]*)>|([^\s)]+))(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)"#,
    )
    .expect("the markdown image pattern compiles")
});
static HTML_IMAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)<img\b[^>]*?\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)
        .expect("the html image pattern compiles")
});

#[derive(Clone)]
pub struct GuestState {
    pub ctx: Arc<ServerContext>,
    pub rpc: RpcState,
}

// ── Errors ───────────────────────────────────────────────────────────

/// TS `GuestShareAccessError`: the message comes from `reason`, never from a cause.
fn error(reason: &str) -> Response {
    let message = match reason {
        "invalid" => "This guest link is not valid.",
        "inactive" => "This guest link is no longer active.",
        "used" => "This guest link was already used.",
        "busy" => "Wait for the owner to answer your earlier messages.",
        "stale_page" => "This page is for an older guest link. Reload it to continue.",
        "rejected" => "The owner's server rejected this request.",
        "empty" => "Write a message or attach a file.",
        "too_many_files" => "Attach up to 4 files to a message.",
        "too_large" => "Attached files can total up to 10 MB per message.",
        "unsupported_file" => {
            "This file cannot be attached. Images must be PNG, JPEG, GIF, or WebP."
        }
        "files_busy" => {
            "Wait for the owner to answer your earlier messages before you attach more files."
        }
        _ => "This item is not available.",
    };
    let status = match reason {
        "invalid" | "inactive" | "unavailable" => StatusCode::FORBIDDEN,
        "empty" | "too_many_files" | "too_large" | "unsupported_file" => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    };
    no_store(
        (
            status,
            axum::Json(json!({"reason":reason,"message":message})),
        )
            .into_response(),
    )
}

/// TS `badRequest`: a request the route cannot read.
fn bad_request() -> Response {
    no_store(
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"reason":"invalid","message":"The request was not valid."})),
        )
            .into_response(),
    )
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(NO_STORE);
    response
}

fn guest_json(body: Value) -> Response {
    no_store((StatusCode::OK, axum::Json(body)).into_response())
}

// ── Signing ──────────────────────────────────────────────────────────

/// The guest-share key from `<secrets>/guest-share-signing-key.bin`, created once with `0700` /
/// `0600` modes. A new key is written to a fresh `create_new` file and hard-linked into place,
/// so a concurrent reader only ever sees a complete key and two creators never both win.
fn load_or_create_key(state_dir: &Path) -> std::io::Result<[u8; 32]> {
    let directory = crate::auth::secrets_dir(state_dir);
    std::fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join(SIGNING_KEY_FILE);
    if std::fs::symlink_metadata(&path).is_err() {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|error| std::io::Error::other(error.to_string()))?;
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|error| std::io::Error::other(error.to_string()))?;
        let candidate = directory.join(format!(".{SIGNING_KEY_FILE}.{}", hex::encode(nonce)));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&candidate)?;
        let written = file.write_all(&key).and_then(|()| file.sync_all());
        let linked = written.and_then(|()| std::fs::hard_link(&candidate, &path));
        let _ = std::fs::remove_file(&candidate);
        match linked {
            Ok(()) => return Ok(key),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let metadata = std::fs::symlink_metadata(&path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("the guest signing key is not a file"));
    }
    std::fs::read(&path)?
        .try_into()
        .map_err(|_| std::io::Error::other("the guest signing key is not 32 bytes"))
}

fn key(ctx: &ServerContext) -> Option<[u8; 32]> {
    if let Some(key) = ctx.guest_signing_key.get() {
        return Some(*key);
    }
    let loaded = load_or_create_key(&ctx.paths.state_dir).ok()?;
    Some(*ctx.guest_signing_key.get_or_init(|| loaded))
}

fn mac(key: &[u8; 32], payload: &str) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    mac.finalize().into_bytes().into()
}

/// Decodes canonical unpadded base64url of exactly `length` bytes, so a re-encoded, padded or
/// longer tag never verifies.
fn decode_tag(text: &str, length: usize) -> Option<Vec<u8>> {
    let decoded = B64.decode(text).ok()?;
    (decoded.len() == length && B64.encode(&decoded) == text).then_some(decoded)
}

/// An invite is `<shareId>.<first 16 bytes of HMAC("guest-invite:<shareId>")>`, compared in
/// constant time.
fn verify_invite(key: &[u8; 32], share_id: &str, signature: &str) -> bool {
    let Some(decoded) = decode_tag(signature, INVITE_SIGNATURE_BYTES) else {
        return false;
    };
    let expected = mac(key, &format!("guest-invite:{share_id}"));
    bool::from(decoded.ct_eq(&expected[..INVITE_SIGNATURE_BYTES]))
}

fn verify_signature(key: &[u8; 32], payload: &str, signature: &str) -> bool {
    decode_tag(signature, SESSION_SIGNATURE_BYTES)
        .is_some_and(|decoded| bool::from(decoded.ct_eq(&mac(key, payload))))
}

/// `<payload>.<signature>` with both parts present and nothing after them.
fn split_token(token: &str) -> Option<(&str, &str)> {
    let mut parts = token.split('.');
    let (payload, signature) = (parts.next()?, parts.next()?);
    (!payload.is_empty() && !signature.is_empty() && parts.next().is_none())
        .then_some((payload, signature))
}

#[derive(Debug, Clone)]
struct Claims {
    thread_id: String,
    share_id: String,
}

fn verify_session(key: &[u8; 32], token: &str) -> Option<Claims> {
    let (payload, signature) = split_token(token)?;
    if !verify_signature(key, payload, signature) {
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

// ── Authorization ────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Invite,
    Session,
}

/// The thread row's payload, read without the rest of the projection.
async fn thread_payload(ctx: &ServerContext, thread_id: &str) -> Result<Option<Value>, ()> {
    let owned = thread_id.to_owned();
    let text = ctx
        .pool
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                    [owned],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })
        .await
        .map_err(|_| ())?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn expired(share: &Value) -> bool {
    share
        .get("expiresAt")
        .and_then(Value::as_str)
        .and_then(|iso| DateTimeUtc::parse(iso).ok())
        .is_none_or(|at| crate::http::now_ms() >= at.epoch_millis())
}

/// TS `GuestShareService.authorize`: the beta is on, the thread is live, and its share is the
/// claimed one, unexpired and (for a session) joined. Returns the thread and its share.
async fn authorize(
    ctx: &ServerContext,
    claims: &Claims,
    kind: TokenKind,
) -> Result<(Value, Value), Response> {
    if !crate::http::settings_flag(ctx, "guestSharingEnabled") {
        return Err(error("inactive"));
    }
    let thread = thread_payload(ctx, &claims.thread_id)
        .await
        .map_err(|()| error("inactive"))?
        .ok_or_else(|| error("inactive"))?;
    let share = thread
        .get("guestShare")
        .filter(|share| share.is_object())
        .cloned()
        .ok_or_else(|| error("inactive"))?;
    let live = share.get("id").and_then(Value::as_str) == Some(claims.share_id.as_str())
        && thread.get("archivedAt").is_none_or(Value::is_null)
        && thread.get("deletedAt").is_none_or(Value::is_null)
        && !expired(&share)
        && (kind == TokenKind::Invite || share.get("guestName").is_some_and(Value::is_string));
    if !live {
        return Err(error("inactive"));
    }
    Ok((thread, share))
}

/// The session for the share the request names in `?share=`; every `Cookie` header counts.
fn session_claims(
    ctx: &ServerContext,
    headers: &HeaderMap,
    share: Option<&str>,
) -> Result<Claims, Response> {
    let token = share
        .and_then(|share| t3_rpc::ws::cookie_value(headers, &format!("t3_guest_{share}")))
        .ok_or_else(|| error("invalid"))?;
    let key = key(ctx).ok_or_else(internal_error)?;
    verify_session(&key, &token).ok_or_else(|| error("invalid"))
}

async fn authorize_session(
    ctx: &ServerContext,
    headers: &HeaderMap,
    share: Option<&str>,
) -> Result<(Claims, Value, Value), Response> {
    let claims = session_claims(ctx, headers, share)?;
    let (thread, share) = authorize(ctx, &claims, TokenKind::Session).await?;
    Ok((claims, thread, share))
}

// ── Redeem ───────────────────────────────────────────────────────────

/// Control characters and separators break the attribution line; direction overrides would
/// let one name look like another (TS `NAME_BREAKING_CHARACTER`).
fn breaks_name(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{2028}'
                | '\u{2029}'
                | '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// TS `GuestRedeemRequest`: a trimmed credential and a trimmed one-line name of 1–40 characters.
fn redeem_fields(body: &Value) -> Option<(String, String)> {
    let credential = t3_contracts::js::js_trim(body.get("credential")?.as_str()?);
    let name = t3_contracts::js::js_trim(body.get("name")?.as_str()?);
    let valid = !credential.is_empty()
        && !name.is_empty()
        && name.encode_utf16().count() <= GUEST_NAME_MAX_LENGTH
        && !name.chars().any(breaks_name);
    valid.then(|| (credential.to_owned(), name.to_owned()))
}

async fn read_json(parts: &axum::http::request::Parts, body: axum::body::Body) -> Option<Value> {
    require_json(&parts.headers).ok()?;
    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if declared > JSON_MAX_BODY_BYTES {
        return None;
    }
    let bytes = axum::body::to_bytes(body, JSON_MAX_BODY_BYTES).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

async fn redeem(State(state): State<GuestState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Some((credential, name)) = read_json(&parts, body)
        .await
        .as_ref()
        .and_then(redeem_fields)
    else {
        return bad_request();
    };
    let Some(key) = key(&state.ctx) else {
        return internal_error();
    };
    let Some((share_id, signature)) = split_token(&credential) else {
        return error("invalid");
    };
    if !verify_invite(&key, share_id, signature) {
        return error("invalid");
    }
    let share_id = share_id.to_owned();
    let lookup = share_id.clone();
    let thread_id = match state.ctx.pool.read(move |conn| {
        Ok(conn.query_row(
            "SELECT thread_id FROM orchestration_v2_projection_threads WHERE json_extract(payload_json, '$.guestShare.id') = ?1 LIMIT 1",
            [lookup],
            |row| row.get::<_, String>(0),
        ).optional()?)
    }).await {
        Ok(Some(thread_id)) => thread_id,
        Ok(None) => return error("invalid"),
        Err(_) => return error("inactive"),
    };
    let claims = Claims {
        thread_id,
        share_id,
    };
    let (_, share) = match authorize(&state.ctx, &claims, TokenKind::Invite).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    if !share.get("guestName").is_none_or(Value::is_null) {
        return error("used");
    }
    // The Rust reducer does not take guest commands yet, so the redeem is the same projection
    // transition, made atomic by its `guestName IS null` guard.
    let (thread, share_for_write, guest_name) = (
        claims.thread_id.clone(),
        claims.share_id.clone(),
        name.clone(),
    );
    let updated = state.ctx.pool.write(move |conn| {
        Ok(conn.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = json_set(payload_json, '$.guestShare.guestName', ?2) WHERE thread_id = ?1 AND json_extract(payload_json, '$.guestShare.id') = ?3 AND json_type(payload_json, '$.guestShare.guestName') = 'null'",
            rusqlite::params![thread, guest_name, share_for_write],
        )?)
    }).await;
    match updated {
        Ok(1) => {}
        Ok(_) => return error("used"),
        Err(_) => return error("rejected"),
    }
    let payload = B64.encode(
        json!({"kind":"session","threadId":claims.thread_id,"shareId":claims.share_id}).to_string(),
    );
    let token = format!("{payload}.{}", B64.encode(mac(&key, &payload)));
    let cookie = format!(
        "t3_guest_{}={token}; Max-Age={SESSION_MAX_AGE_SECONDS}; Path={GUEST_ROUTE_PREFIX}; HttpOnly; Secure; SameSite=Strict",
        claims.share_id,
    );
    let mut response = no_store(StatusCode::NO_CONTENT.into_response());
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

// ── Reads ────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct GuestQuery {
    share: Option<String>,
    cursor: Option<String>,
    item: Option<String>,
    id: Option<String>,
    path: Option<String>,
}

/// A guest sees that a file changed, never the text of the change, wherever the item sits.
fn strip_file_text(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("file_change") {
                for key in ["diffStr", "oldStr", "newStr"] {
                    map.remove(key);
                }
            }
            for child in map.values_mut() {
                strip_file_text(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_file_text),
        _ => {}
    }
}

/// Every turn item the shared thread shows: its own, then a fork's inherited ones.
fn thread_items(projection: &Value) -> impl Iterator<Item = &Value> {
    let own = projection
        .get("turnItems")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let visible = projection
        .get("visibleTurnItems")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("item"));
    own.chain(visible)
}

fn find_item<'a>(projection: &'a Value, item_id: &str) -> Option<&'a Value> {
    thread_items(projection).find(|item| item.get("id").and_then(Value::as_str) == Some(item_id))
}

async fn shared_projection(
    state: &GuestState,
    headers: &HeaderMap,
    query: &GuestQuery,
) -> Result<(Claims, Value, Value, Value), Response> {
    let (claims, thread, share) =
        authorize_session(&state.ctx, headers, query.share.as_deref()).await?;
    let projection = load_projection(&state.ctx, &claims.thread_id)
        .await
        .map_err(|_| error("inactive"))?;
    Ok((claims, thread, share, projection))
}

async fn session(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    match authorize_session(&state.ctx, &headers, query.share.as_deref()).await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(response) => response,
    }
}

async fn history(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(cursor) = query.cursor.clone().filter(|cursor| !cursor.is_empty()) else {
        return bad_request();
    };
    let (claims, _, _, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let sequence =
        crate::handlers_peer_links::snapshot_sequence(&state.ctx, &claims.thread_id).await;
    match crate::handlers_peer_links::history_page(&projection, sequence, &cursor) {
        Ok(mut page) => {
            strip_file_text(&mut page);
            guest_json(page)
        }
        Err(_) => error("unavailable"),
    }
}

async fn item(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(item_id) = query.item.clone().filter(|id| !id.is_empty()) else {
        return bad_request();
    };
    let (_, _, _, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(mut item) = find_item(&projection, &item_id).cloned() else {
        return error("unavailable");
    };
    strip_file_text(&mut item);
    guest_json(json!({ "item": item }))
}

/// TS `GuestShareView`: the share as its guest sees it.
fn share_view(thread: &Value, share: &Value) -> Value {
    let model_name = thread
        .pointer("/modelSelection/model")
        .and_then(Value::as_str)
        .map(t3_contracts::js::js_trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Agent");
    json!({
        "shareId": share.get("id").cloned().unwrap_or(Value::Null),
        "title": thread.get("title").and_then(Value::as_str).unwrap_or_default(),
        "guestName": share.get("guestName").cloned().unwrap_or(Value::Null),
        "expiresAt": share.get("expiresAt").cloned().unwrap_or(Value::Null),
        "messages": share.get("messages").cloned().unwrap_or_else(|| json!([])),
        "model": { "driver": Value::Null, "name": model_name },
    })
}

fn event_stream(frames: &[Value]) -> Response {
    let body = frames.iter().fold(String::new(), |mut body, frame| {
        let _ = write!(body, "data: {frame}\n\n");
        body
    });
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, no-transform"),
    );
    headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    response
}

/// TS `GuestStreamEvent` frames: the `view`, then the thread's snapshot as a `thread` item.
async fn stream(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let (claims, thread, share, mut projection) =
        match shared_projection(&state, &headers, &query).await {
            Ok(found) => found,
            Err(response) => return response,
        };
    strip_file_text(&mut projection);
    let sequence =
        crate::handlers_peer_links::snapshot_sequence(&state.ctx, &claims.thread_id).await;
    event_stream(&[
        json!({ "type": "view", "view": share_view(&thread, &share) }),
        json!({
            "type": "thread",
            "item": {
                "kind": "snapshot",
                "snapshotSequence": sequence,
                "projection": projection,
                "historyCursor": Value::Null,
                "hasMoreHistory": false,
                "latestLocalTurnOrdinal": Value::Null,
            },
        }),
    ])
}

/// TS `commandOutput`: only a command item of the shared thread. This server keeps no live
/// output hub, so it sends the stored output as one final frame; `running: false` ends it.
async fn command_output(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(item_id) = query.item.clone().filter(|id| !id.is_empty()) else {
        return bad_request();
    };
    let (_, _, _, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(item) = find_item(&projection, &item_id)
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("command_execution"))
    else {
        return error("unavailable");
    };
    let text = ["aggregatedOutput", "output"]
        .iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .unwrap_or_default();
    event_stream(&[json!({"kind":"replace","text":text,"truncated":false,"running":false})])
}

// ── Files ────────────────────────────────────────────────────────────

/// Opens `path` without following a final symlink or blocking on a FIFO, and reads it only
/// when the opened handle is a regular file of at most `max` bytes.
fn read_regular_file(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .custom_flags((nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits());
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// TS `IMAGE_SIGNATURES`: an image must be what its type says.
fn matches_image_signature(mime_type: &str, header: &[u8]) -> bool {
    match mime_type {
        "image/png" => header.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        "image/jpeg" => header.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => header.starts_with(b"GIF8"),
        "image/webp" => header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

fn image_type_for_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn image_extension(mime_type: &str) -> &'static str {
    match mime_type {
        "image/gif" => ".gif",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        _ => ".bin",
    }
}

/// TS `attachmentFileExtension`: a short alphanumeric extension, else `.bin`.
fn attachment_file_extension(file_name: &str) -> String {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension {
        Some(extension)
            if extension != "part"
                && (1..=10).contains(&extension.len())
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!(".{extension}")
        }
        _ => ".bin".to_owned(),
    }
}

/// TS `toSafeThreadAttachmentSegment`.
fn thread_segment(thread_id: &str) -> Option<String> {
    let mut segment = String::new();
    for character in t3_contracts::js::js_trim(thread_id).to_lowercase().chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            segment.push(character);
        } else if !segment.ends_with('-') {
            segment.push('-');
        }
    }
    while segment.contains("--") {
        segment = segment.replace("--", "-");
    }
    let trimmed: String = segment.trim_matches(['-', '_']).chars().take(80).collect();
    let trimmed = trimmed.trim_end_matches(['-', '_']).to_owned();
    match trimmed.as_str() {
        "" => None,
        "pending" => Some("_pending".to_owned()),
        _ => Some(trimmed),
    }
}

fn attachments_dir(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("attachments")
}

/// `<attachments>/<name>` for one plain file name, under the canonical attachments directory.
fn confined(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut components = Path::new(name).components();
    let single = matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none();
    if !single || name.contains('\0') {
        return None;
    }
    Some(dir.canonicalize().ok()?.join(name))
}

/// TS `attachmentRelativePath`: an image is stored by its type, any other file by its name.
fn attachment_file_name(attachment: &Value) -> Option<String> {
    let id = attachment.get("id").and_then(Value::as_str)?;
    ATTACHMENT_ID.is_match(id).then_some(())?;
    let suffix = match attachment.get("type").and_then(Value::as_str)? {
        "image" => image_extension(attachment.get("mimeType").and_then(Value::as_str)?).to_owned(),
        "file" => attachment_file_extension(attachment.get("name").and_then(Value::as_str)?),
        _ => return None,
    };
    Some(format!("{id}{suffix}"))
}

/// TS `GuestShareService.attachment`: the exact id among the share's undismissed messages, the
/// thread's messages, or a fork's inherited user messages. Never a substring match.
fn shared_attachment(share: &Value, projection: &Value, id: &str) -> Option<Value> {
    let with_id = |attachments: Option<&Value>| {
        attachments?
            .as_array()?
            .iter()
            .find(|attachment| attachment.get("id").and_then(Value::as_str) == Some(id))
            .cloned()
    };
    let from_share = share
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("status").and_then(Value::as_str) != Some("dismissed"))
        .find_map(|message| with_id(message.get("attachments")));
    let from_messages = || {
        projection
            .get("messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|message| with_id(message.get("attachments")))
    };
    let from_fork = || {
        thread_items(projection)
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("user_message"))
            .find_map(|item| with_id(item.get("attachments")))
    };
    from_share.or_else(from_messages).or_else(from_fork)
}

fn file_response(bytes: Vec<u8>, content_type: &str, disposition: Option<&str>) -> Response {
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, NO_STORE);
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(content_type)
            .unwrap_or(header::HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(FILE_CONTENT_SECURITY_POLICY),
    );
    if let Some(value) = disposition.and_then(|value| header::HeaderValue::from_str(value).ok()) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// `attachment; filename="<ascii>"; filename*=UTF-8''<percent-encoded>`.
fn download_disposition(kind: &str, name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = url::form_urlencoded::byte_serialize(name.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

async fn attachment(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(id) = query.id.clone().filter(|id| !id.is_empty()) else {
        return bad_request();
    };
    let (_, _, share, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(found) = shared_attachment(&share, &projection, &id) else {
        return error("unavailable");
    };
    let Some(path) =
        attachment_file_name(&found).and_then(|name| confined(&attachments_dir(&state.ctx), &name))
    else {
        return error("unavailable");
    };
    let Some(bytes) = read_regular_file(&path, GUEST_MESSAGE_MAX_ATTACHMENT_BYTES as u64 * 4)
    else {
        return error("unavailable");
    };
    let mime_type = found
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let inline_image = found.get("type").and_then(Value::as_str) == Some("image")
        && matches!(
            mime_type,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        );
    if inline_image {
        return file_response(bytes, mime_type, None);
    }
    let name = found.get("name").and_then(Value::as_str).unwrap_or("file");
    file_response(
        bytes,
        "application/octet-stream",
        Some(&download_disposition("attachment", name)),
    )
}

/// TS `isNetworkPath` / `isAbsolutePath`.
fn is_network_path(path: &str) -> bool {
    let mut characters = path.chars();
    matches!(
        (characters.next(), characters.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

fn is_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || is_network_path(path)
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

/// TS `guestHostImageType`: an absolute local path ending in one of the four image types.
fn guest_host_image_type(path: &str) -> Option<&'static str> {
    if !is_absolute_path(path) || is_network_path(path) {
        return None;
    }
    image_type_for_extension(path.rsplit('.').next()?)
}

fn percent_decode(text: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", text.replace('+', "%2B")).as_bytes())
        .next()
        .map_or_else(|| text.to_owned(), |(_, value)| value.into_owned())
}

/// TS `markdownDestinationHostPath`: a `file:` URL's path, or the destination without its
/// query and fragment, percent-decoded.
fn destination_host_path(source: &str) -> Option<String> {
    if source.len() >= 5 && source[..5].eq_ignore_ascii_case("file:") {
        let url = url::Url::parse(source).ok()?;
        if url
            .host_str()
            .is_some_and(|host| !host.is_empty() && host != "localhost")
        {
            return None;
        }
        return Some(percent_decode(url.path()));
    }
    let path = source.split(['?', '#']).next().unwrap_or_default();
    Some(percent_decode(path))
}

/// Whether an agent reply in the shared thread shows the image at `path`.
fn replies_show_image(projection: &Value, path: &str) -> bool {
    thread_items(projection)
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("assistant_message"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .filter(|text| text.contains("![") || text.to_ascii_lowercase().contains("<img"))
        .any(|text| {
            let markdown = MARKDOWN_IMAGE
                .captures_iter(text)
                .filter_map(|captures| captures.get(1).or_else(|| captures.get(2)));
            let html = HTML_IMAGE.captures_iter(text).filter_map(|captures| {
                captures
                    .get(1)
                    .or_else(|| captures.get(2))
                    .or_else(|| captures.get(3))
            });
            markdown
                .chain(html)
                .filter_map(|source| destination_host_path(source.as_str().trim()))
                .any(|source| source == path)
        })
}

/// TS `GuestShareService.media`: only an image of a checked type that an agent reply shows,
/// whose opened bytes are that image.
async fn media(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(raw) = query
        .path
        .clone()
        .filter(|path| !path.is_empty() && !path.contains('\0'))
    else {
        return bad_request();
    };
    let (_, _, _, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(mime_type) = guest_host_image_type(&raw) else {
        return error("unavailable");
    };
    if !replies_show_image(&projection, &raw) {
        return error("unavailable");
    }
    let path = PathBuf::from(&raw);
    let read = tokio::task::spawn_blocking(move || read_regular_file(&path, MEDIA_MAX_BYTES))
        .await
        .ok()
        .flatten();
    match read {
        Some(bytes)
            if matches_image_signature(
                mime_type,
                &bytes[..bytes.len().min(SIGNATURE_HEADER_BYTES)],
            ) =>
        {
            file_response(bytes, mime_type, None)
        }
        _ => error("unavailable"),
    }
}

/// TS `resolveT3McpToolId(name) === "html_render"`, for the server aliases T3 Code uses.
fn is_html_render_tool(name: &str) -> bool {
    let name = name.trim();
    if name == "html_render" {
        return true;
    }
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
    {
        return tool == "html_render"
            && T3_MCP_SERVER_ALIASES.contains(&server.to_ascii_lowercase().as_str());
    }
    T3_MCP_SERVER_ALIASES.iter().any(|alias| {
        name.len() > alias.len()
            && name[..alias.len()].eq_ignore_ascii_case(alias)
            && matches!(name.as_bytes()[alias.len()], b'.' | b':' | b'/')
            && &name[alias.len() + 1..] == "html_render"
    })
}

/// The `htmlRender` reference a tool's output carries: on the output itself, its structured
/// content, or a text content block's JSON. A failed call carries none.
fn html_render_reference(output: &Value) -> Option<Value> {
    let output = match output {
        Value::String(text) => serde_json::from_str(text).ok()?,
        other => other.clone(),
    };
    if output.get("isError") == Some(&Value::Bool(true)) {
        return None;
    }
    let texts = output
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .filter_map(|text| serde_json::from_str::<Value>(text).ok());
    std::iter::once(output.clone())
        .chain(output.get("structuredContent").cloned())
        .chain(texts)
        .find_map(|candidate| candidate.get("htmlRender").cloned())
        .filter(|reference| {
            reference
                .get("attachmentId")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty() && id.len() <= 256)
                && reference.get("title").is_some_and(Value::is_string)
                && reference.get("height").is_some_and(Value::is_number)
        })
}

/// TS `resolveAttachmentPathById`: an existing regular file for a well-formed id.
fn resolve_attachment_by_id(dir: &Path, attachment_id: &str) -> Option<PathBuf> {
    let captures = ATTACHMENT_ID.captures(attachment_id)?;
    let candidates: Vec<String> = match captures.get(3) {
        Some(extension) => vec![format!(
            "{attachment_id}.{}",
            extension.as_str().to_ascii_lowercase()
        )],
        None => ATTACHMENT_FILENAME_EXTENSIONS
            .iter()
            .map(|extension| format!("{attachment_id}{extension}"))
            .collect(),
    };
    candidates.iter().find_map(|name| {
        let path = confined(dir, name)?;
        std::fs::symlink_metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| path)
    })
}

/// TS `render`: an `html_render` item of the shared thread, served as sandboxed HTML.
async fn render(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(item_id) = query.item.clone().filter(|id| !id.is_empty()) else {
        return bad_request();
    };
    let (claims, _, _, projection) = match shared_projection(&state, &headers, &query).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let Some(item) = find_item(&projection, &item_id)
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("dynamic_tool"))
        .filter(|item| {
            item.get("toolName")
                .and_then(Value::as_str)
                .is_some_and(is_html_render_tool)
        })
    else {
        return error("unavailable");
    };
    let Some(reference) = item.get("output").and_then(html_render_reference) else {
        return error("unavailable");
    };
    let attachment_id = reference["attachmentId"].as_str().unwrap_or_default();
    let item_thread = item
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or(claims.thread_id.as_str());
    // Only this thread's renders: a fork's inherited page stays with its source.
    let owned = ATTACHMENT_ID
        .captures(attachment_id)
        .and_then(|captures| captures.get(1))
        .map(|segment| segment.as_str().to_ascii_lowercase())
        == thread_segment(item_thread);
    let Some(path) = owned
        .then(|| resolve_attachment_by_id(&attachments_dir(&state.ctx), attachment_id))
        .flatten()
    else {
        return error("unavailable");
    };
    let Some(bytes) = read_regular_file(&path, MEDIA_MAX_BYTES) else {
        return error("unavailable");
    };
    let title: String = reference["title"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = if title.is_empty() {
        "HTML".to_owned()
    } else {
        title.chars().take(120).collect()
    };
    let mut response = file_response(
        bytes,
        "text/html; charset=utf-8",
        Some(&download_disposition("inline", &format!("{title}.html"))),
    );
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(RENDER_CONTENT_SECURITY_POLICY),
    );
    response
}

// ── Submit ───────────────────────────────────────────────────────────

#[derive(Debug)]
struct Upload {
    name: String,
    content_type: String,
    bytes: Vec<u8>,
}

#[derive(Debug)]
struct Submission {
    share_id: String,
    text: String,
    uploads: Vec<Upload>,
}

/// TS `GuestSubmitRequest`: a share id and trimmed text of at most 4,000 characters.
fn submit_fields(share_id: Option<&str>, text: Option<&str>) -> Option<(String, String)> {
    let share_id = t3_contracts::js::js_trim(share_id?);
    let text = t3_contracts::js::js_trim(text?);
    (!share_id.is_empty() && text.encode_utf16().count() <= GUEST_MESSAGE_MAX_LENGTH)
        .then(|| (share_id.to_owned(), text.to_owned()))
}

struct Part {
    name: String,
    file_name: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

/// A `Content-Disposition`/`Content-Type` parameter, quoted or bare.
fn header_param(value: &str, key: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|param| {
        let (name, raw) = param.trim().split_once('=')?;
        name.trim().eq_ignore_ascii_case(key).then(|| {
            raw.trim()
                .strip_prefix('"')
                .and_then(|raw| raw.strip_suffix('"'))
                .unwrap_or(raw.trim())
                .to_owned()
        })
    })
}

/// A bounded `multipart/form-data` reader: too many parts is `too_many_files`, anything it
/// cannot read is `rejected`, as TS maps the parser's errors.
fn parse_multipart(content_type: &str, body: &[u8]) -> Result<Vec<Part>, &'static str> {
    let boundary = header_param(content_type, "boundary")
        .filter(|boundary| !boundary.is_empty() && boundary.len() <= 200)
        .ok_or("rejected")?;
    let delimiter = format!("--{boundary}");
    let mut cursor = find(body, delimiter.as_bytes(), 0).ok_or("rejected")? + delimiter.len();
    let mut parts = Vec::new();
    loop {
        if body.get(cursor..cursor + 2) == Some(b"--") {
            return Ok(parts);
        }
        if body.get(cursor..cursor + 2) != Some(b"\r\n") {
            return Err("rejected");
        }
        if parts.len() == MULTIPART_MAX_PARTS {
            return Err("too_many_files");
        }
        let head_end = find(body, b"\r\n\r\n", cursor + 2).ok_or("rejected")?;
        let head = std::str::from_utf8(&body[cursor + 2..head_end]).map_err(|_| "rejected")?;
        let (mut name, mut file_name, mut part_type) = (None, None, None);
        for line in head.split("\r\n") {
            let Some((key, value)) = line.split_once(':') else {
                return Err("rejected");
            };
            if key.trim().eq_ignore_ascii_case("content-disposition") {
                name = header_param(value, "name");
                file_name = header_param(value, "filename");
            } else if key.trim().eq_ignore_ascii_case("content-type") {
                part_type = Some(value.trim().to_owned());
            }
        }
        let closing = format!("\r\n{delimiter}");
        let data_end = find(body, closing.as_bytes(), head_end + 4).ok_or("rejected")?;
        parts.push(Part {
            name: name.ok_or("rejected")?,
            file_name,
            content_type: part_type,
            data: body[head_end + 4..data_end].to_vec(),
        });
        cursor = data_end + closing.len();
    }
}

/// TS `readSubmission`: JSON (text only) or multipart form data with `file` parts. `Ok(None)`
/// is a body that is not a submission (400 `invalid`); `Err` carries the access reason.
async fn read_submission(
    parts: &axum::http::request::Parts,
    body: axum::body::Body,
) -> Result<Option<Submission>, &'static str> {
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    if !content_type.starts_with("multipart/form-data") {
        let fields = read_json(parts, body).await.and_then(|body| {
            submit_fields(
                body.get("shareId").and_then(Value::as_str),
                body.get("text").and_then(Value::as_str),
            )
        });
        return Ok(fields.map(|(share_id, text)| Submission {
            share_id,
            text,
            uploads: Vec::new(),
        }));
    }
    let bytes = axum::body::to_bytes(body, MULTIPART_MAX_BODY_BYTES)
        .await
        .map_err(|_| "too_large")?;
    let mut share_id = None;
    let mut text = None;
    let mut uploads = Vec::new();
    for part in parse_multipart(&content_type, &bytes)? {
        match (part.name.as_str(), part.file_name) {
            ("file", Some(file_name)) => uploads.push(Upload {
                name: file_name,
                content_type: part.content_type.unwrap_or_default(),
                bytes: part.data,
            }),
            ("shareId", None) => share_id = String::from_utf8(part.data).ok(),
            // Form data sends every line break as CRLF; the textarea gave the guest LF.
            ("text", None) => {
                text = String::from_utf8(part.data)
                    .ok()
                    .map(|text| text.replace("\r\n", "\n"));
            }
            _ => {}
        }
    }
    Ok(submit_fields(
        share_id.as_deref(),
        Some(text.as_deref().unwrap_or_default()),
    )
    .map(|(share_id, text)| Submission {
        share_id,
        text,
        uploads,
    }))
}

/// TS `safeName`.
fn safe_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '\\' | '/' | '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned: String = t3_contracts::js::js_trim(&cleaned)
        .chars()
        .take(255)
        .collect();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

/// TS `classifyGuestUploads`: the attachments the files become, or why they are refused.
fn classify_uploads(uploads: &[Upload]) -> Result<Vec<Map<String, Value>>, &'static str> {
    if uploads.len() > GUEST_MESSAGE_MAX_ATTACHMENTS {
        return Err("too_many_files");
    }
    let total: usize = uploads.iter().map(|upload| upload.bytes.len()).sum();
    if total > GUEST_MESSAGE_MAX_ATTACHMENT_BYTES {
        return Err("too_large");
    }
    uploads
        .iter()
        .map(|upload| {
            let declared = upload
                .content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let mime_type = if declared.is_empty() {
                "application/octet-stream".to_owned()
            } else {
                declared
            };
            if upload.bytes.is_empty() {
                return Err("unsupported_file");
            }
            let mut attachment = Map::new();
            if mime_type.starts_with("image/") {
                let header = &upload.bytes[..upload.bytes.len().min(SIGNATURE_HEADER_BYTES)];
                if !matches_image_signature(&mime_type, header) {
                    return Err("unsupported_file");
                }
                attachment.insert("type".to_owned(), json!("image"));
                attachment.insert("name".to_owned(), json!(safe_name(&upload.name, "image")));
                attachment.insert("mimeType".to_owned(), json!(mime_type));
            } else {
                attachment.insert("type".to_owned(), json!("file"));
                attachment.insert("name".to_owned(), json!(safe_name(&upload.name, "file")));
                attachment.insert(
                    "mimeType".to_owned(),
                    json!(if mime_type.len() <= 100 {
                        mime_type
                    } else {
                        "application/octet-stream".to_owned()
                    }),
                );
            }
            attachment.insert("sizeBytes".to_owned(), json!(upload.bytes.len()));
            Ok(attachment)
        })
        .collect()
}

fn uuid_v4() -> Option<String> {
    crate::bootstrap::uuid_v4().ok()
}

/// TS `storeUploads`: each file becomes one of the thread's attachments, written once.
fn store_uploads(
    dir: &Path,
    thread_id: &str,
    drafts: Vec<Map<String, Value>>,
    uploads: &[Upload],
) -> Result<Vec<(Value, PathBuf)>, ()> {
    let segment = thread_segment(thread_id).ok_or(())?;
    std::fs::create_dir_all(dir).map_err(|_| ())?;
    let mut stored: Vec<(Value, PathBuf)> = Vec::new();
    for (mut draft, upload) in drafts.into_iter().zip(uploads) {
        let result = (|| {
            let uuid = uuid_v4().ok_or(())?;
            let id = if draft["type"] == "file" {
                let extension =
                    attachment_file_extension(draft["name"].as_str().unwrap_or_default());
                format!("{segment}-{uuid}-{}", extension.trim_start_matches('.'))
            } else {
                format!("{segment}-{uuid}")
            };
            draft.insert("id".to_owned(), json!(id));
            let attachment = Value::Object(draft);
            let path = attachment_file_name(&attachment)
                .and_then(|name| confined(dir, &name))
                .ok_or(())?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|_| ())?;
            file.write_all(&upload.bytes).map_err(|_| ())?;
            Ok::<_, ()>((attachment, path))
        })();
        let Ok(entry) = result else {
            remove_stored(&stored);
            return Err(());
        };
        stored.push(entry);
    }
    Ok(stored)
}

fn remove_stored(stored: &[(Value, PathBuf)]) {
    for (_, path) in stored {
        let _ = std::fs::remove_file(path);
    }
}

fn pending_messages(share: &Value) -> impl Iterator<Item = &Value> {
    share
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("status").and_then(Value::as_str) == Some("pending"))
}

/// TS decider `thread.guest-message.submit`: busy past three waiting messages, `files_busy`
/// past 20 MB of waiting files.
fn submit_refusal(share: &Value, new_bytes: u64, has_files: bool) -> Option<&'static str> {
    if pending_messages(share).count() >= GUEST_PENDING_MESSAGE_LIMIT {
        return Some("busy");
    }
    let pending_bytes: u64 = pending_messages(share)
        .filter_map(|message| message.get("attachments").and_then(Value::as_array))
        .flatten()
        .filter_map(|attachment| attachment.get("sizeBytes").and_then(Value::as_u64))
        .sum();
    (has_files && pending_bytes + new_bytes > GUEST_PENDING_ATTACHMENT_BYTES_LIMIT)
        .then_some("files_busy")
}

/// Appends the guest's message in one transaction, re-checking the TS decider's rules against
/// the share as it is now rather than as the request first read it.
fn append_message(
    conn: &mut rusqlite::Connection,
    claims: &Claims,
    message: Value,
    new_bytes: u64,
    has_files: bool,
    now: &str,
) -> Result<Result<(), &'static str>, t3_sqlite::error::SqliteError> {
    let tx = conn.transaction()?;
    let payload: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [&claims.thread_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(mut thread) = payload.and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Ok(Err("inactive"));
    };
    let Some(share) = thread
        .get_mut("guestShare")
        .filter(|share| share.is_object())
    else {
        return Ok(Err("inactive"));
    };
    if share.get("id").and_then(Value::as_str) != Some(claims.share_id.as_str())
        || share.get("guestName").is_none_or(Value::is_null)
        || expired(share)
    {
        return Ok(Err("inactive"));
    }
    if let Some(reason) = submit_refusal(share, new_bytes, has_files) {
        return Ok(Err(reason));
    }
    let Some(messages) = share
        .as_object_mut()
        .map(|share| share.entry("messages").or_insert_with(|| json!([])))
        .and_then(Value::as_array_mut)
    else {
        return Ok(Err("rejected"));
    };
    messages.push(message);
    tx.execute(
        "UPDATE orchestration_v2_projection_threads SET payload_json = ?2, updated_at = ?3 WHERE thread_id = ?1",
        rusqlite::params![claims.thread_id, thread.to_string(), now],
    )?;
    tx.commit()?;
    Ok(Ok(()))
}

async fn submit(
    State(state): State<GuestState>,
    Query(query): Query<GuestQuery>,
    request: Request,
) -> Response {
    // The session is checked before the body is read, so only a guest can make the server
    // parse and store up to 10 MB.
    let (parts, body) = request.into_parts();
    let (claims, _, share) =
        match authorize_session(&state.ctx, &parts.headers, query.share.as_deref()).await {
            Ok(found) => found,
            Err(response) => return response,
        };
    let submission = match read_submission(&parts, body).await {
        Ok(Some(submission)) if query.share.as_deref() == Some(submission.share_id.as_str()) => {
            submission
        }
        Ok(_) => return bad_request(),
        Err(reason) => return error(reason),
    };
    if share.get("id").and_then(Value::as_str) != Some(submission.share_id.as_str()) {
        return error("stale_page");
    }
    if submission.text.is_empty() && submission.uploads.is_empty() {
        return error("empty");
    }
    let drafts = match classify_uploads(&submission.uploads) {
        Ok(drafts) => drafts,
        Err(reason) => return error(reason),
    };
    let new_bytes = submission
        .uploads
        .iter()
        .map(|upload| upload.bytes.len() as u64)
        .sum();
    if let Some(reason) = submit_refusal(&share, new_bytes, !drafts.is_empty()) {
        return error(reason);
    }
    let Some(message_id) = uuid_v4() else {
        return internal_error();
    };
    let Ok(now) = crate::handlers::now_iso() else {
        return internal_error();
    };
    let dir = attachments_dir(&state.ctx);
    let thread_for_files = claims.thread_id.clone();
    let uploads = submission.uploads;
    let Ok(Ok(stored)) = tokio::task::spawn_blocking(move || {
        store_uploads(&dir, &thread_for_files, drafts, &uploads)
    })
    .await
    else {
        return error("rejected");
    };
    let mut message = json!({
        "id": message_id,
        "text": submission.text,
        "status": "pending",
        "submittedAt": now,
    });
    if !stored.is_empty() {
        message["attachments"] = Value::Array(stored.iter().map(|(a, _)| a.clone()).collect());
    }
    let has_files = !stored.is_empty();
    let write_claims = claims.clone();
    let outcome = state
        .ctx
        .pool
        .write(move |conn| append_message(conn, &write_claims, message, new_bytes, has_files, &now))
        .await;
    match outcome {
        Ok(Ok(())) => no_store(StatusCode::NO_CONTENT.into_response()),
        Ok(Err(reason)) => {
            remove_stored(&stored);
            error(reason)
        }
        Err(_) => {
            remove_stored(&stored);
            error("rejected")
        }
    }
}

// ── Connect devices ──────────────────────────────────────────────────

/// A trimmed, non-empty string field (TS `TrimmedNonEmptyString`).
fn trimmed_field(body: &Value, key: &str) -> Option<String> {
    let value = t3_contracts::js::js_trim(body.get(key)?.as_str()?);
    (!value.is_empty() && value.len() <= 512).then(|| value.to_owned())
}

/// Reads an `access:write` caller's JSON body; anything less never reaches the device store.
async fn connect_request(state: &GuestState, request: Request) -> Result<Value, Response> {
    let (parts, body) = request.into_parts();
    let (session, _) = authenticated(&state.rpc.auth, parts.headers.clone()).await?;
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite) {
        return Err(scope_required(AuthEnvironmentScope::AccessWrite));
    }
    if require_json(&parts.headers).is_err() {
        return Err(crate::http::bad_request("the connect device payload"));
    }
    let bytes = axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES)
        .await
        .map_err(|_| crate::http::bad_request("the connect device payload"))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| crate::http::bad_request("the connect device payload"))
}

/// TS `approveConnectRequest`: trusts the key of an active link that waits for approval.
async fn approve_connect(State(state): State<GuestState>, request: Request) -> Response {
    let body = match connect_request(&state, request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(link_id) = trimmed_field(&body, "pairingLinkId") else {
        return crate::http::bad_request("the connect device payload");
    };
    let Ok(now) = crate::handlers::now_iso() else {
        return internal_error();
    };
    let approved = state
        .ctx
        .pool
        .write(move |conn| {
            let tx = conn.transaction()?;
            let link: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT proof_key_thumbprint, requested_client_json FROM auth_pairing_links
                     WHERE id = ?1 AND revoked_at IS NULL AND consumed_at IS NULL AND expires_at > ?2
                       AND requires_connect_approval = 1 AND proof_key_thumbprint IS NOT NULL",
                    rusqlite::params![link_id, now],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((thumbprint, client)) = link else {
                return Ok(false);
            };
            tx.execute(
                "INSERT INTO auth_connect_devices (proof_key_thumbprint, client_json, approved_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (proof_key_thumbprint) DO UPDATE
                   SET client_json = COALESCE(excluded.client_json, auth_connect_devices.client_json)",
                rusqlite::params![thumbprint, client, now],
            )?;
            tx.commit()?;
            Ok(true)
        })
        .await;
    match approved {
        Ok(approved) => json_response(json!({ "approved": approved })),
        Err(_) => internal_error(),
    }
}

/// TS `EnvironmentAuth.revokeConnectDevice`.
async fn revoke_connect(State(state): State<GuestState>, request: Request) -> Response {
    let body = match connect_request(&state, request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(thumbprint) = trimmed_field(&body, "proofKeyThumbprint") else {
        return crate::http::bad_request("the connect device payload");
    };
    let revoked = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.revoke_connect_device(&thumbprint, crate::http::now_ms())
    })
    .await;
    match revoked {
        Some(Ok(revoked)) => json_response(json!({ "revoked": revoked })),
        _ => internal_error(),
    }
}

pub fn routes(rpc: RpcState, ctx: Arc<ServerContext>) -> axum::Router {
    let route = |path: &str| format!("{GUEST_ROUTE_PREFIX}/{path}");
    let guest = axum::Router::new()
        .route(&route("redeem"), axum::routing::post(redeem))
        .route(&route("session"), axum::routing::get(session))
        .route(&route("history"), axum::routing::get(history))
        .route(&route("item"), axum::routing::get(item))
        .route(&route("stream"), axum::routing::get(stream))
        .route(&route("messages"), axum::routing::post(submit))
        .route(&route("attachment"), axum::routing::get(attachment))
        .route(&route("command-output"), axum::routing::get(command_output))
        .route(&route("media"), axum::routing::get(media))
        .route(&route("render"), axum::routing::get(render))
        // Every guest answer is per-session and must never be cached on the way.
        .layer(axum::middleware::map_response(
            |response: Response| async move { no_store(response) },
        ));
    guest
        .route(CONNECT_APPROVE_ROUTE, axum::routing::post(approve_connect))
        .route(CONNECT_REVOKE_ROUTE, axum::routing::post(revoke_connect))
        .with_state(GuestState { ctx, rpc })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_tags_must_be_canonical_16_byte_hmac_prefixes() {
        let key = [7u8; 32];
        let full = mac(&key, "guest-invite:share-one");
        let good = B64.encode(&full[..16]);
        assert!(verify_invite(&key, "share-one", &good));
        assert!(
            !verify_invite(&key, "share-one", &B64.encode(full)),
            "a full 32-byte tag verified"
        );
        assert!(
            !verify_invite(&key, "share-two", &good),
            "a tag verified for another share"
        );
        let mut flipped = full;
        flipped[15] ^= 1;
        assert!(!verify_invite(
            &key,
            "share-one",
            &B64.encode(&flipped[..16])
        ));
        // The last character of 16 bytes carries 4 spare bits: a non-canonical encoding of the
        // same bytes is refused.
        let mut noncanonical = good.clone();
        let last = noncanonical.pop().expect("tag");
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let index = alphabet.find(last).expect("base64url");
        noncanonical.push(alphabet.as_bytes()[(index & !0b11) | 0b01] as char);
        assert!(!verify_invite(&key, "share-one", &noncanonical));
    }

    #[test]
    fn guest_names_reject_line_and_direction_controls() {
        for name in [
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{061C}b",
            "a\nb",
            "   ",
        ] {
            assert!(
                redeem_fields(&json!({"credential":"x.y","name":name})).is_none(),
                "{name:?}"
            );
        }
        assert_eq!(
            redeem_fields(&json!({"credential":" x.y ","name":"  Ada  "})),
            Some(("x.y".to_owned(), "Ada".to_owned()))
        );
        assert!(redeem_fields(&json!({"credential":"x.y","name":"a".repeat(41)})).is_none());
    }

    #[test]
    fn file_change_text_is_stripped_everywhere() {
        let mut value = json!({"turnItems":[{"type":"file_change","diffStr":"d","oldStr":"o","newStr":"n","path":"p"}],"visibleTurnItems":[{"item":{"type":"file_change","diffStr":"d"}}]});
        strip_file_text(&mut value);
        let text = value.to_string();
        assert!(!text.contains("diffStr") && !text.contains("oldStr") && !text.contains("newStr"));
        assert!(text.contains("\"path\":\"p\""));
    }

    #[test]
    fn multipart_reads_fields_and_files_and_bounds_parts() {
        let body = b"--b\r\nContent-Disposition: form-data; name=\"shareId\"\r\n\r\ns1\r\n--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b--\r\n";
        let parts = parse_multipart("multipart/form-data; boundary=b", body).expect("parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].file_name.as_deref(), Some("a.txt"));
        assert_eq!(parts[1].data, b"hi");
        let many: Vec<u8> = (0..9)
            .flat_map(|_| {
                b"--b\r\nContent-Disposition: form-data; name=\"x\"\r\n\r\nv\r\n".to_vec()
            })
            .chain(b"--b--".to_vec())
            .collect();
        assert!(matches!(
            parse_multipart("multipart/form-data; boundary=b", &many),
            Err("too_many_files")
        ));
    }

    #[test]
    fn media_requires_an_image_path_an_agent_reply_shows() {
        assert_eq!(guest_host_image_type("/etc/passwd"), None);
        assert_eq!(guest_host_image_type("//server/share/a.png"), None);
        assert_eq!(guest_host_image_type("relative/a.png"), None);
        assert_eq!(guest_host_image_type("/tmp/a.PNG"), Some("image/png"));
        let projection = json!({"turnItems":[
            {"id":"a","type":"assistant_message","text":"see ![shot](/tmp/a%20b.png \"t\") and <img src='file:///tmp/c.gif'>"},
            {"id":"u","type":"user_message","text":"![x](/tmp/user.png)"}
        ]});
        assert!(replies_show_image(&projection, "/tmp/a b.png"));
        assert!(replies_show_image(&projection, "/tmp/c.gif"));
        assert!(
            !replies_show_image(&projection, "/tmp/user.png"),
            "a user message authorized media"
        );
        assert!(
            !replies_show_image(&projection, "/tmp/a"),
            "a substring authorized media"
        );
    }
}
