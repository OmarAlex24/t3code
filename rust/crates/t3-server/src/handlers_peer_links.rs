//! `peerLinks.*` RPCs and the authenticated `/api/links/thread/*` routes (Wave 4D).

#![allow(clippy::unused_async)]

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use bytes::Bytes;
use futures_util::StreamExt as _;
use http_body_util::{BodyExt as _, Full};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rusqlite::OptionalExtension as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use t3_contracts::DateTimeUtc;
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_rpc::ws::RpcState;

use crate::handlers::{ServerContext, load_projection};
use crate::http::json_response;

pub const PEER_LINKS_LIST: &str = "peerLinks.list";
pub const PEER_LINKS_NAMES: &str = "peerLinks.names";
pub const PEER_LINKS_LINK: &str = "peerLinks.link";
pub const PEER_LINKS_UNLINK: &str = "peerLinks.unlink";
pub const PEER_LINKS_PAIR_CLIENT: &str = "peerLinks.pairClient";
pub const PEER_LINKS_PAIR_LINK: &str = "peerLinks.pairLink";
pub const PEER_LINKS_ANSWER_REQUEST: &str = "peerLinks.answerRequest";
pub const PEER_LINKS_SUBSCRIBE_THREAD: &str = "peerLinks.subscribeThread";
pub const PEER_LINKS_THREAD_HISTORY_PAGE: &str = "peerLinks.threadHistoryPage";
pub const PEER_LINKS_THREAD_ITEM: &str = "peerLinks.threadItem";

pub const LINK_THREAD_STREAM_ROUTE: &str = "/api/links/thread/stream";
pub const LINK_THREAD_HISTORY_ROUTE: &str = "/api/links/thread/history";
pub const LINK_THREAD_ITEM_ROUTE: &str = "/api/links/thread/item";

const PEER_COLUMNS: &str = "environment_id, secret_name, label, urls_json, access, linked_at, expires_at, last_reached_at, last_error, fenced";
const MAX_PEER_BODY_BYTES: usize = 1024 * 1024;
const PEER_TIMEOUT: Duration = Duration::from_secs(3);
/// TS `SILENT_STREAM_TIMEOUT`: a peer stream quiet past its heartbeats has dropped.
const SILENT_STREAM_TIMEOUT: Duration = Duration::from_secs(75);
const LINK_EXPIRES_AT_HEADER: &str = "t3-link-expires-at";
const LINKED_ENVIRONMENTS_OFF: &str =
    "Linked environments is off on this machine. Turn it on in Settings → Labs.";
/// TS `AuthMcpClientAccess`.
const ACCESS_LEVELS: [&str; 5] = [
    "read-only",
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];

type PeerClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, Full<Bytes>>;

/// The one client every peer-link request shares. It speaks TLS with the webpki roots and,
/// like every hyper client, never follows a redirect, so a link token reaches only the origin
/// that just answered as the peer.
#[derive(Default)]
pub struct PeerHttp(std::sync::OnceLock<PeerClient>);

impl PeerHttp {
    fn client(&self) -> &PeerClient {
        self.0.get_or_init(|| {
            let connector = hyper_rustls::HttpsConnectorBuilder::new()
                .with_webpki_roots()
                .https_or_http()
                .enable_http1()
                .build();
            Client::builder(TokioExecutor::new()).build(connector)
        })
    }
}

#[derive(Clone)]
pub struct LinkHttpState {
    pub rpc: RpcState,
    pub ctx: Arc<ServerContext>,
}

#[derive(Debug, Clone)]
struct PeerRow {
    environment_id: String,
    secret_name: String,
    label: String,
    urls_json: String,
    access: String,
    linked_at: String,
    expires_at: String,
    last_reached_at: Option<String>,
    last_error: Option<String>,
    fenced: i64,
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PeerRow> {
    Ok(PeerRow {
        environment_id: row.get(0)?,
        secret_name: row.get(1)?,
        label: row.get(2)?,
        urls_json: row.get(3)?,
        access: row.get(4)?,
        linked_at: row.get(5)?,
        expires_at: row.get(6)?,
        last_reached_at: row.get(7)?,
        last_error: row.get(8)?,
        fenced: row.get(9)?,
    })
}

fn defect(message: impl Into<String>) -> RpcFailure {
    RpcFailure::Die(Value::String(message.into()))
}

fn link_error(reason: &str, message: impl Into<String>) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "PeerLinkError",
        "reason": reason,
        "message": message.into(),
    }))
}

fn thread_read_error(reason: &str, label: Option<&str>, message: impl Into<String>) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "PeerLinkThreadReadError",
        "reason": reason,
        "label": label,
        "message": message.into(),
    }))
}

fn object(input: &Value) -> Result<&Map<String, Value>, RpcFailure> {
    input
        .as_object()
        .ok_or_else(|| defect("peerLinks input must be an object"))
}

fn required(input: &Value, key: &str, max: usize) -> Result<String, RpcFailure> {
    let value = object(input)?
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| defect(format!("peerLinks input requires {key}")))?;
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(defect(format!("peerLinks input has an invalid {key}")));
    }
    Ok(value.to_owned())
}

/// TS `isLocalLoopbackHost`: `localhost`, `::1`, or `127.0.0.0/8`.
fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => name.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
    }
}

/// TS `isTailnetHost`: MagicDNS or Tailscale's `fd7a:115c:a1e0::/48`.
fn is_tailnet_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => name
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .ends_with(".ts.net"),
        url::Host::Ipv4(_) => false,
        url::Host::Ipv6(address) => address.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// TS `peerOrigin`: credentials may go only to `http`/`https` origins, and plain `http` only to
/// this machine or a Tailscale host. The address as given never reaches an error string.
fn peer_origin(raw: &str) -> Result<String, RpcFailure> {
    let not_web = || {
        link_error(
            "unreachable",
            "That address is not an http or https address.",
        )
    };
    if raw.chars().any(char::is_control) || raw.len() > 2048 {
        return Err(not_web());
    }
    let parsed = url::Url::parse(raw).map_err(|_| not_web())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(not_web());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(not_web());
    }
    let origin = parsed.origin().ascii_serialization();
    let host = parsed.host().ok_or_else(not_web)?;
    if parsed.scheme() == "http" && !is_loopback_host(&host) && !is_tailnet_host(&host) {
        return Err(link_error(
            "unreachable",
            format!(
                "{origin} is plain http, which would send the link's credentials unencrypted. Use its https address, or its Tailscale address."
            ),
        ));
    }
    Ok(origin)
}

fn epoch_ms(iso: &str) -> i64 {
    DateTimeUtc::parse(iso).map_or(0, DateTimeUtc::epoch_millis)
}

/// TS `toLink`'s `expiresAt`: a link whose token predates link fencing (`fenced = 0`) would not
/// be fenced by its peer, so like an expired link only a new pairing code brings it back.
fn effective_expiry(row: &PeerRow) -> &str {
    if row.fenced == 1 {
        &row.expires_at
    } else {
        &row.linked_at
    }
}

fn link_expired(row: &PeerRow) -> bool {
    epoch_ms(effective_expiry(row)) <= crate::http::now_ms()
}

fn peer_value(row: &PeerRow, summary: bool) -> Value {
    let urls = serde_json::from_str(&row.urls_json).unwrap_or_else(|_| json!([]));
    let expires_at = effective_expiry(row).to_owned();
    let status = if link_expired(row) {
        "expired"
    } else if row.last_error.is_some() {
        "unreachable"
    } else {
        "reachable"
    };
    let mut value = Map::new();
    value.insert(
        "environmentId".to_owned(),
        json!(row.environment_id.clone()),
    );
    value.insert("label".to_owned(), json!(row.label.clone()));
    value.insert("urls".to_owned(), urls);
    value.insert("access".to_owned(), json!(row.access.clone()));
    value.insert("linkedAt".to_owned(), json!(row.linked_at.clone()));
    value.insert("expiresAt".to_owned(), json!(expires_at));
    value.insert(
        "lastReachedAt".to_owned(),
        row.last_reached_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    value.insert(
        "lastError".to_owned(),
        row.last_error.clone().map_or(Value::Null, Value::String),
    );
    if summary {
        value.insert("status".to_owned(), json!(status));
    }
    Value::Object(value)
}

async fn peer_rows(ctx: &Arc<ServerContext>) -> Result<Vec<PeerRow>, RpcFailure> {
    ctx.pool
        .read(|conn| {
            let sql = format!(
                "SELECT {PEER_COLUMNS} FROM peer_environment_links ORDER BY label, environment_id"
            );
            let mut statement = conn.prepare(&sql)?;
            Ok(statement
                .query_map([], read_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .map_err(|_error| {
            link_error(
                "storage",
                "Linked environments could not be read or saved here.",
            )
        })
}

async fn peer_row(
    ctx: &Arc<ServerContext>,
    environment_id: &str,
) -> Result<Option<PeerRow>, RpcFailure> {
    let owned = environment_id.to_owned();
    ctx.pool
        .read(move |conn| {
            let sql = format!(
                "SELECT {PEER_COLUMNS} FROM peer_environment_links WHERE environment_id = ?1"
            );
            Ok(conn.query_row(&sql, [owned], read_row).optional()?)
        })
        .await
        .map_err(|_error| {
            link_error(
                "storage",
                "Linked environments could not be read or saved here.",
            )
        })
}

fn secret_path(ctx: &ServerContext, name: &str) -> Result<std::path::PathBuf, RpcFailure> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        return Err(link_error(
            "storage",
            "Linked environments could not be read or saved here.",
        ));
    }
    Ok(crate::auth::secrets_dir(&ctx.paths.state_dir).join(format!("{name}.bin")))
}

fn read_secret(ctx: &ServerContext, name: &str) -> Result<Option<String>, RpcFailure> {
    let path = secret_path(ctx, name)?;
    match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            link_error(
                "storage",
                "Linked environments could not be read or saved here.",
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(link_error(
            "storage",
            "Linked environments could not be read or saved here.",
        )),
    }
}

fn remove_secret(ctx: &ServerContext, name: &str) {
    if let Ok(path) = secret_path(ctx, name) {
        let _ = std::fs::remove_file(path);
    }
}

async fn list(ctx: Arc<ServerContext>) -> Result<Value, RpcFailure> {
    // Contractually this object never carries `secret_name` or the token behind it.
    Ok(
        json!({"links": peer_rows(&ctx).await?.iter().map(|row| peer_value(row, true)).collect::<Vec<_>>() }),
    )
}

async fn names(ctx: Arc<ServerContext>) -> Result<Value, RpcFailure> {
    Ok(
        json!({"links": peer_rows(&ctx).await?.iter().filter(|row| !link_expired(row)).map(|row| json!({"environmentId":row.environment_id,"label":row.label})).collect::<Vec<_>>() }),
    )
}

fn links_enabled(ctx: &ServerContext) -> bool {
    crate::http::settings_flag(ctx, "linkedEnvironmentsEnabled")
}

fn valid_access(input: &Value, method: &str) -> Result<(), RpcFailure> {
    let access = required(input, "access", 64)?;
    if !ACCESS_LEVELS.contains(&access.as_str()) {
        return Err(defect(format!("{method} access is invalid")));
    }
    Ok(())
}

async fn link(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    if !links_enabled(&ctx) {
        return Err(link_error("disabled", LINKED_ENVIRONMENTS_OFF));
    }
    let raw_url = required(&input, "url", 2048)?;
    let origin = peer_origin(&raw_url)?;
    for alternate in object(&input)?
        .get("alternateUrls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(alternate) = alternate.as_str() else {
            return Err(defect("peerLinks.link alternateUrls must be strings"));
        };
        peer_origin(alternate)?;
    }
    let _pairing_code = required(&input, "pairingCode", 256)?;
    valid_access(&input, "peerLinks.link")?;
    // The OAuth handshake is deliberately not faked: no row or token is stored until the peer
    // completes registration, approval and token exchange. This Rust server does not yet expose
    // those peer endpoints, so a direct link to it correctly reports incompatibility/unreachable.
    Err(link_error(
        "unreachable",
        format!("{origin} did not answer as a T3 Code environment this version understands."),
    ))
}

async fn unlink(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let environment_id = required(&input, "environmentId", 256)?;
    let owned = environment_id.clone();
    let deleted = ctx
        .pool
        .write(move |conn| {
            let sql = format!(
                "SELECT {PEER_COLUMNS} FROM peer_environment_links WHERE environment_id = ?1"
            );
            let rows = {
                let mut statement = conn.prepare(&sql)?;
                statement
                    .query_map([owned.clone()], read_row)?
                    .collect::<Result<Vec<_>, rusqlite::Error>>()?
            };
            conn.execute(
                "DELETE FROM peer_environment_links WHERE environment_id = ?1",
                [owned],
            )?;
            Ok(rows)
        })
        .await
        .map_err(|_error| {
            link_error(
                "storage",
                "Linked environments could not be read or saved here.",
            )
        })?;
    for row in &deleted {
        remove_secret(&ctx, &row.secret_name);
    }
    Ok(json!({"removed": !deleted.is_empty(), "endedThere": false}))
}

fn unknown_link(environment_id: &str) -> RpcFailure {
    link_error(
        "unknown_link",
        format!(
            "This environment is not linked to {environment_id}. t3_environment_links lists the linked ones."
        ),
    )
}

async fn http_get(
    ctx: &ServerContext,
    url: &str,
    bearer: Option<&str>,
) -> Result<hyper::Response<hyper::body::Incoming>, ()> {
    let mut builder = hyper::Request::builder().method("GET").uri(url);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = builder
        .body(Full::<Bytes>::new(Bytes::new()))
        .map_err(|_| ())?;
    tokio::time::timeout(PEER_TIMEOUT, ctx.peer_http.client().request(request))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

async fn read_body(response: hyper::Response<hyper::body::Incoming>) -> Result<Bytes, ()> {
    let limited = http_body_util::Limited::new(response.into_body(), MAX_PEER_BODY_BYTES);
    Ok(tokio::time::timeout(PEER_TIMEOUT, limited.collect())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?
        .to_bytes())
}

/// Records whether the peer answered, so listing shows it. Awaited: a write that outlives the
/// request would land after a later outcome.
async fn record_outcome(ctx: &ServerContext, environment_id: &str, error: Option<String>) {
    let environment_id = environment_id.to_owned();
    let now = crate::handlers::now_iso().unwrap_or_default();
    let _ = ctx
        .pool
        .write(move |conn| {
            if let Some(error) = error {
                conn.execute(
                    "UPDATE peer_environment_links SET last_error = ?2 WHERE environment_id = ?1",
                    rusqlite::params![environment_id, error],
                )?;
            } else {
                conn.execute(
                    "UPDATE peer_environment_links SET last_reached_at = ?2, last_error = NULL WHERE environment_id = ?1",
                    rusqlite::params![environment_id, now],
                )?;
            }
            Ok(())
        })
        .await;
}

/// TS `recordExpiry`: the peer renews a link each time it is used and says when it now ends.
async fn record_expiry(ctx: &ServerContext, environment_id: &str, headers: &hyper::HeaderMap) {
    let Some(expires_at) = headers
        .get(LINK_EXPIRES_AT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| DateTimeUtc::parse(value).ok())
    else {
        return;
    };
    let environment_id = environment_id.to_owned();
    let expires_at = expires_at.to_iso_string();
    let _ = ctx
        .pool
        .write(move |conn| {
            conn.execute(
                "UPDATE peer_environment_links SET expires_at = ?2 WHERE environment_id = ?1 AND fenced = 1",
                rusqlite::params![environment_id, expires_at],
            )?;
            Ok(())
        })
        .await;
}

/// A stored link resolved to an address that still answers as that peer.
struct ResolvedLink {
    origin: String,
    token: String,
    capabilities: Value,
}

/// TS `PeerLinks.resolve`: an unexpired, fenced link whose token goes only to an address that
/// still answers as that peer, and only when the peer holds a linked agent to its limits.
async fn resolve_link(
    ctx: &Arc<ServerContext>,
    environment_id: &str,
) -> Result<ResolvedLink, RpcFailure> {
    let Some(row) = peer_row(ctx, environment_id).await? else {
        return Err(unknown_link(environment_id));
    };
    if link_expired(&row) {
        return Err(link_error(
            "expired",
            format!(
                "The link to {} expired. Link it again with a new pairing code from {}.",
                row.label, row.label
            ),
        ));
    }
    let Some(token) = read_secret(ctx, &row.secret_name)? else {
        return Err(link_error(
            "unknown_link",
            format!(
                "The link to {} lost its credential. Link it again.",
                row.label
            ),
        ));
    };
    let urls: Vec<String> = serde_json::from_str(&row.urls_json).unwrap_or_default();
    for raw in &urls {
        let Ok(origin) = peer_origin(raw) else {
            continue;
        };
        let descriptor_url = format!("{origin}{}", crate::http::ENVIRONMENT_DESCRIPTOR_PATH);
        let Ok(response) = http_get(ctx, &descriptor_url, None).await else {
            continue;
        };
        if response.status() != hyper::StatusCode::OK {
            continue;
        }
        let Ok(body) = read_body(response).await else {
            continue;
        };
        let Ok(descriptor) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if descriptor.get("environmentId").and_then(Value::as_str) != Some(environment_id) {
            continue;
        }
        let capabilities = descriptor
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let holds = |key: &str| capabilities.get(key) == Some(&Value::Bool(true));
        if !holds("mcpModeLimitHeader") || !holds("linkFence") {
            return Err(link_error(
                "incompatible",
                format!(
                    "{} runs a T3 Code version that cannot keep a linked agent's limits. Update it, then link again.",
                    row.label
                ),
            ));
        }
        return Ok(ResolvedLink {
            origin,
            token,
            capabilities,
        });
    }
    Err(link_error(
        "unreachable",
        format!("{} did not answer at {}.", row.label, urls.join(", ")),
    ))
}

fn query_encode(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>(),
                url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// TS `unreachable`.
fn relay_unreachable(label: &str) -> RpcFailure {
    thread_read_error(
        "unreachable",
        Some(label),
        format!("{label} did not answer."),
    )
}

/// TS `fromLinkError`: a link that cannot be used, as the client that asked hears it.
fn from_link_error(error: RpcFailure, label: &str) -> RpcFailure {
    let RpcFailure::Fail(value) = error else {
        return error;
    };
    // Only these reasons pass through; any other link failure reads as unreachable.
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .filter(|reason| matches!(*reason, "unknown_link" | "expired" | "incompatible"))
        .unwrap_or("unreachable");
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("The linked environment did not answer.")
        .to_owned();
    thread_read_error(reason, Some(label), message)
}

/// TS `fromStatus`: the linked environment's refusal, as the client that asked hears it.
fn from_status(status: u16, code: Option<&str>, label: &str) -> RpcFailure {
    match (status, code) {
        (404, Some("thread_not_found")) => thread_read_error(
            "thread_not_found",
            Some(label),
            format!("That thread is no longer on {label}."),
        ),
        (404, _) => thread_read_error(
            "incompatible",
            Some(label),
            format!(
                "{label} runs a T3 Code version that does not share its threads over a link. Update it to read its threads from here."
            ),
        ),
        (401 | 403, Some("linked_environments_off")) => thread_read_error(
            "rejected",
            Some(label),
            format!(
                "{label} has Linked environments turned off. Turn it on in its Settings → Labs."
            ),
        ),
        (401 | 403, _) => thread_read_error(
            "rejected",
            Some(label),
            format!(
                "{label} refused the read. Its link may have been revoked there; link it again."
            ),
        ),
        _ => relay_unreachable(label),
    }
}

/// TS `PeerThreadRelay.open`: the linked environment's answer to one thread route, after the
/// beta, the link, its fence and the peer's thread capability all allow the read.
async fn open_relay(
    ctx: &Arc<ServerContext>,
    environment_id: &str,
    route: &str,
    params: &[(&str, &str)],
) -> Result<(String, hyper::Response<hyper::body::Incoming>), RpcFailure> {
    if !links_enabled(ctx) {
        return Err(thread_read_error("disabled", None, LINKED_ENVIRONMENTS_OFF));
    }
    let Some(row) = peer_row(ctx, environment_id).await.map_err(|_| {
        thread_read_error(
            "unreachable",
            None,
            "This environment could not read its links.",
        )
    })?
    else {
        return Err(thread_read_error(
            "unknown_link",
            None,
            "This environment is no longer linked to the one this thread is on.",
        ));
    };
    let label = row.label;
    let resolved = resolve_link(ctx, environment_id)
        .await
        .map_err(|error| from_link_error(error, &label))?;
    if resolved.capabilities.get("linkThreadStream") != Some(&Value::Bool(true)) {
        return Err(from_status(404, None, &label));
    }
    let url = format!("{}{route}?{}", resolved.origin, query_encode(params));
    let response = http_get(ctx, &url, Some(&resolved.token))
        .await
        .map_err(|()| relay_unreachable(&label))?;
    let status = response.status().as_u16();
    if status != 200 {
        let code = read_body(response)
            .await
            .ok()
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .and_then(|body| body.get("error").and_then(Value::as_str).map(str::to_owned));
        let failure = from_status(status, code.as_deref(), &label);
        let not_found =
            matches!(&failure, RpcFailure::Fail(value) if value["reason"] == "thread_not_found");
        let message = match &failure {
            RpcFailure::Fail(value) => value["message"].as_str().map(str::to_owned),
            RpcFailure::Die(_) => None,
        };
        record_outcome(ctx, environment_id, if not_found { None } else { message }).await;
        return Err(failure);
    }
    record_outcome(ctx, environment_id, None).await;
    record_expiry(ctx, environment_id, response.headers()).await;
    Ok((label, response))
}

async fn remote_read(
    ctx: Arc<ServerContext>,
    input: Value,
    history: bool,
) -> Result<Value, RpcFailure> {
    let environment_id = required(&input, "environmentId", 256)?;
    let thread_id = required(&input, "threadId", 256)?;
    let (route, key, value) = if history {
        (
            LINK_THREAD_HISTORY_ROUTE,
            "cursor",
            required(&input, "cursor", 4096)?,
        )
    } else {
        (
            LINK_THREAD_ITEM_ROUTE,
            "item",
            required(&input, "itemId", 256)?,
        )
    };
    let (label, response) = open_relay(
        &ctx,
        &environment_id,
        route,
        &[("thread", thread_id.as_str()), (key, value.as_str())],
    )
    .await?;
    let body = read_body(response)
        .await
        .map_err(|()| relay_unreachable(&label))?;
    serde_json::from_slice(&body).map_err(|_| relay_unreachable(&label))
}

/// One complete server-sent event's `data`, per the SSE rules: `data:` lines join with `\n`, a
/// blank line ends the event, comments (`: ping`) and other fields are ignored.
fn next_sse_data(buffer: &mut String) -> Option<Option<String>> {
    let end = buffer.find("\n\n")?;
    let event: String = buffer.drain(..end + 2).collect();
    let mut data: Option<String> = None;
    for line in event.lines() {
        let line = line.trim_end_matches('\r');
        let Some(value) = line.strip_prefix("data") else {
            continue;
        };
        let Some(value) = value
            .strip_prefix(':')
            .or((value.is_empty()).then_some(value))
        else {
            continue;
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match &mut data {
            Some(joined) => {
                joined.push('\n');
                joined.push_str(value);
            }
            None => data = Some(value.to_owned()),
        }
    }
    Some(data)
}

fn subscribe_remote(
    ctx: Arc<ServerContext>,
    input: Value,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send + 'static {
    let start = async move {
        let environment_id = required(&input, "environmentId", 256)?;
        let thread_id = required(&input, "threadId", 256)?;
        open_relay(
            &ctx,
            &environment_id,
            LINK_THREAD_STREAM_ROUTE,
            &[("thread", thread_id.as_str())],
        )
        .await
    };
    futures_util::stream::once(start).flat_map(|started| match started {
        Err(error) => futures_util::stream::once(async move { Err(error) }).boxed(),
        Ok((label, response)) => {
            let state = (
                String::new(),
                response.into_body().into_data_stream(),
                false,
                label,
            );
            futures_util::stream::unfold(
                state,
                |(mut buffered, mut chunks, ended, label)| async move {
                    if ended {
                        return None;
                    }
                    loop {
                        while let Some(data) = next_sse_data(&mut buffered) {
                            // An item this version cannot read is skipped, as the owner's client skips it.
                            let Some(item) = data
                                .and_then(|data| serde_json::from_str::<Value>(&data).ok())
                                .filter(|item| {
                                    item.get("kind")
                                        .and_then(Value::as_str)
                                        .is_some_and(|kind| kind != "unknown-event")
                                })
                            else {
                                continue;
                            };
                            return Some((Ok(item), (buffered, chunks, ended, label)));
                        }
                        match tokio::time::timeout(SILENT_STREAM_TIMEOUT, chunks.next()).await {
                            Ok(Some(Ok(frame)))
                                if buffered.len() + frame.len() <= MAX_PEER_BODY_BYTES =>
                            {
                                buffered.push_str(&String::from_utf8_lossy(&frame));
                            }
                            // The peer closed, stalled, or sent an oversized event: the client
                            // hears it and asks again.
                            _ => {
                                let failure = relay_unreachable(&label);
                                return Some((Err(failure), (buffered, chunks, true, label)));
                            }
                        }
                    }
                },
            )
            .boxed()
        }
    })
}

async fn pair_client(input: Value) -> Result<Value, RpcFailure> {
    let environment_id = required(&input, "environmentId", 256)?;
    Err(unknown_link(&environment_id))
}

async fn pair_link(input: Value) -> Result<Value, RpcFailure> {
    let environment_id = required(&input, "environmentId", 256)?;
    valid_access(&input, "peerLinks.pairLink")?;
    Err(unknown_link(&environment_id))
}

async fn answer_request(input: Value) -> Result<Value, RpcFailure> {
    let _thread_id = required(&input, "threadId", 256)?;
    let _turn_item_id = required(&input, "turnItemId", 256)?;
    let answer = object(&input)?
        .get("answer")
        .and_then(Value::as_object)
        .ok_or_else(|| defect("peerLinks.answerRequest requires answer"))?;
    let kind = answer
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| defect("peerLinks.answerRequest answer requires type"))?;
    if !matches!(kind, "decline" | "use-existing" | "link") {
        return Err(defect("peerLinks.answerRequest answer type is invalid"));
    }
    Err(RpcFailure::Fail(json!({
        "_tag":"PeerLinkRequestError",
        "reason":"not_found"
    })))
}

#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let list_ctx = Arc::clone(ctx);
    let names_ctx = Arc::clone(ctx);
    let link_ctx = Arc::clone(ctx);
    let unlink_ctx = Arc::clone(ctx);
    let history_ctx = Arc::clone(ctx);
    let item_ctx = Arc::clone(ctx);
    let subscribe_ctx = Arc::clone(ctx);
    router
        .typed_unary(PEER_LINKS_LIST, move |_context, _input: Value| {
            list(Arc::clone(&list_ctx))
        })
        .typed_unary(PEER_LINKS_NAMES, move |_context, _input: Value| {
            names(Arc::clone(&names_ctx))
        })
        .typed_unary(PEER_LINKS_LINK, move |_context, input: Value| {
            link(Arc::clone(&link_ctx), input)
        })
        .typed_unary(PEER_LINKS_UNLINK, move |_context, input: Value| {
            unlink(Arc::clone(&unlink_ctx), input)
        })
        .typed_unary(
            PEER_LINKS_PAIR_CLIENT,
            move |_context, input: Value| async move { pair_client(input).await },
        )
        .typed_unary(
            PEER_LINKS_PAIR_LINK,
            move |_context, input: Value| async move { pair_link(input).await },
        )
        .typed_unary(
            PEER_LINKS_ANSWER_REQUEST,
            move |_context, input: Value| async move { answer_request(input).await },
        )
        .typed_unary(
            PEER_LINKS_THREAD_HISTORY_PAGE,
            move |_context, input: Value| remote_read(Arc::clone(&history_ctx), input, true),
        )
        .typed_unary(PEER_LINKS_THREAD_ITEM, move |_context, input: Value| {
            remote_read(Arc::clone(&item_ctx), input, false)
        })
        .typed_stream(
            PEER_LINKS_SUBSCRIBE_THREAD,
            move |_context, input: Value| subscribe_remote(Arc::clone(&subscribe_ctx), input),
        )
}

#[derive(Debug, Deserialize)]
struct ThreadQuery {
    thread: Option<String>,
    cursor: Option<String>,
    item: Option<String>,
}

fn refusal(status: StatusCode, error: &str) -> Response {
    let mut response = (status, axum::Json(json!({"error":error}))).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// A peer link's admitted read: its thread, the projection read once, and when the link ends.
struct Admitted {
    thread_id: String,
    projection: Value,
    link_expires_at_ms: i64,
}

/// TS `admitLink`: no browser origin, the link's own bearer carrying the signed `plk` claim,
/// the Linked environments beta on here, and a thread that exists and is not deleted.
async fn admit(
    state: &LinkHttpState,
    headers: &axum::http::HeaderMap,
    thread: Option<&String>,
) -> Result<Admitted, Response> {
    if headers.contains_key(header::ORIGIN) {
        return Err(refusal(StatusCode::FORBIDDEN, "origin_not_allowed"));
    }
    let Some(token) = t3_rpc::ws::bearer_token(headers).map(str::to_owned) else {
        return Err(refusal(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    let verified = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.authenticate_mcp_bearer(&token, crate::http::now_ms())
    })
    .await;
    let Some(Ok(authenticated)) = verified else {
        return Err(refusal(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    if !authenticated.peer_link {
        return Err(refusal(StatusCode::FORBIDDEN, "not_a_link_session"));
    }
    if !links_enabled(&state.ctx) {
        return Err(refusal(StatusCode::FORBIDDEN, "linked_environments_off"));
    }
    let Some(thread_id) =
        thread.filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
    else {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid_request"));
    };
    let owned = thread_id.clone();
    let exists = state
        .ctx
        .pool
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT json_type(payload_json, '$.deletedAt') FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                    [owned],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?)
        })
        .await
        .map_err(|_| refusal(StatusCode::INTERNAL_SERVER_ERROR, "thread_read_failed"))?;
    // No row, or a `deletedAt` holding anything but null, is a thread this peer cannot read.
    match exists {
        Some(None) => {}
        Some(Some(kind)) if kind == "null" => {}
        _ => return Err(refusal(StatusCode::NOT_FOUND, "thread_not_found")),
    }
    let projection = load_projection(&state.ctx, thread_id)
        .await
        .map_err(|_| refusal(StatusCode::INTERNAL_SERVER_ERROR, "thread_read_failed"))?;
    Ok(Admitted {
        thread_id: thread_id.clone(),
        projection,
        link_expires_at_ms: authenticated.session.expires_at_ms,
    })
}

/// TS `withLinkExpiry`: a link's peer learns when the session it just renewed now ends.
fn with_link_expiry(mut response: Response, expires_at_ms: i64) -> Response {
    if let Some(value) = DateTimeUtc::from_epoch_millis(expires_at_ms)
        .ok()
        .and_then(|at| header::HeaderValue::from_str(&at.to_iso_string()).ok())
    {
        response.headers_mut().insert(
            header::HeaderName::from_static(LINK_EXPIRES_AT_HEADER),
            value,
        );
    }
    response
}

pub(crate) fn history_page(
    projection: &Value,
    snapshot_sequence: i64,
    cursor: &str,
) -> Result<Value, Response> {
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let valid = decoded.as_ref().is_some_and(|value| {
        value.get("v") == Some(&json!(1))
            && value.get("seq").and_then(Value::as_i64).is_some()
            && value.get("st").and_then(Value::as_str).is_some()
            && value.get("si").and_then(Value::as_str).is_some()
            && value.get("p").and_then(Value::as_i64).is_some()
    });
    if !valid {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid_request"));
    }
    let items = projection
        .get("turnItems")
        .cloned()
        .unwrap_or_else(|| json!([]));
    Ok(json!({
        "snapshotSequence": snapshot_sequence,
        "items": items,
        "nextCursor": Value::Null,
        "hasMoreHistory": false,
    }))
}

pub(crate) async fn snapshot_sequence(ctx: &Arc<ServerContext>, thread_id: &str) -> i64 {
    let owned = thread_id.to_owned();
    ctx.pool
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT MAX(sequence) FROM orchestration_events WHERE aggregate_kind='thread' AND stream_id=?1",
                    [owned],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten()
                .unwrap_or(0))
        })
        .await
        .unwrap_or(0)
}

async fn thread_history(
    State(state): State<LinkHttpState>,
    Query(query): Query<ThreadQuery>,
    request: Request,
) -> Response {
    let admitted = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    let Some(cursor) = query.cursor.filter(|cursor| !cursor.is_empty()) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let sequence = snapshot_sequence(&state.ctx, &admitted.thread_id).await;
    let response = match history_page(&admitted.projection, sequence, &cursor) {
        Ok(page) => json_response(page),
        Err(response) => response,
    };
    with_link_expiry(response, admitted.link_expires_at_ms)
}

fn projected_item(projection: &Value, item_id: &str) -> Option<Value> {
    projection
        .get("turnItems")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|row| {
            let item = row.get("item").unwrap_or(row);
            (item.get("id").and_then(Value::as_str) == Some(item_id)).then(|| item.clone())
        })
}

async fn thread_item(
    State(state): State<LinkHttpState>,
    Query(query): Query<ThreadQuery>,
    request: Request,
) -> Response {
    let admitted = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    let Some(item_id) = query
        .item
        .filter(|item| !item.is_empty() && item.len() <= 256)
    else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_request");
    };
    with_link_expiry(
        json_response(json!({ "item": projected_item(&admitted.projection, &item_id) })),
        admitted.link_expires_at_ms,
    )
}

async fn thread_stream(
    State(state): State<LinkHttpState>,
    Query(query): Query<ThreadQuery>,
    request: Request,
) -> Response {
    let admitted = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(admitted) => admitted,
        Err(response) => return response,
    };
    let sequence = snapshot_sequence(&state.ctx, &admitted.thread_id).await;
    let item = json!({
        "kind":"snapshot",
        "snapshotSequence":sequence,
        "projection":admitted.projection,
        "historyCursor":Value::Null,
        "hasMoreHistory":false,
        "latestLocalTurnOrdinal":Value::Null,
    });
    let mut response = (StatusCode::OK, format!("data: {item}\n\n")).into_response();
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
    with_link_expiry(response, admitted.link_expires_at_ms)
}

pub fn routes(rpc: RpcState, ctx: Arc<ServerContext>) -> axum::Router {
    axum::Router::new()
        .route(LINK_THREAD_STREAM_ROUTE, axum::routing::get(thread_stream))
        .route(
            LINK_THREAD_HISTORY_ROUTE,
            axum::routing::get(thread_history),
        )
        .route(LINK_THREAD_ITEM_ROUTE, axum::routing::get(thread_item))
        .with_state(LinkHttpState { rpc, ctx })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_events_join_data_lines_and_skip_comments() {
        let mut buffer =
            ": ping\n\ndata: {\"a\":\ndata:1}\n\nevent: x\ndata:2\n\npartial".to_owned();
        assert_eq!(next_sse_data(&mut buffer), Some(None));
        assert_eq!(
            next_sse_data(&mut buffer),
            Some(Some("{\"a\":\n1}".to_owned()))
        );
        assert_eq!(next_sse_data(&mut buffer), Some(Some("2".to_owned())));
        assert_eq!(next_sse_data(&mut buffer), None);
        assert_eq!(buffer, "partial");
    }

    #[test]
    fn plain_http_goes_only_to_loopback_or_the_tailnet() {
        for allowed in [
            "http://localhost:1",
            "http://127.0.0.2",
            "http://[::1]:3",
            "http://box.tail1.ts.net",
            "http://[fd7a:115c:a1e0::5]",
            "https://example.com",
        ] {
            assert!(peer_origin(allowed).is_ok(), "{allowed} refused");
        }
        for refused in [
            "http://app.localhost",
            "http://[fd7a:115c:a1e1::5]",
            "http://[::ffff:127.0.0.1]",
            "http://10.0.0.1",
            "ftp://example.com",
        ] {
            assert!(peer_origin(refused).is_err(), "{refused} accepted");
        }
    }

    #[test]
    fn an_unfenced_link_expires_when_it_was_made() {
        let row = |fenced| PeerRow {
            environment_id: "e".to_owned(),
            secret_name: "s".to_owned(),
            label: "L".to_owned(),
            urls_json: "[]".to_owned(),
            access: "read-only".to_owned(),
            linked_at: "2026-01-01T00:00:00.000Z".to_owned(),
            expires_at: "2099-01-01T00:00:00.000Z".to_owned(),
            last_reached_at: None,
            last_error: None,
            fenced,
        };
        assert!(link_expired(&row(0)));
        assert!(!link_expired(&row(1)));
    }

    #[tokio::test]
    async fn the_shared_peer_client_speaks_tls_to_https_origins() {
        use tokio::io::AsyncReadExt as _;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let http = PeerHttp::default();
        let request = hyper::Request::get(format!("https://127.0.0.1:{port}/"))
            .body(Full::<Bytes>::new(Bytes::new()))
            .expect("request");
        let client = http.client().clone();
        let pending = tokio::spawn(async move { client.request(request).await });
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut first = [0u8; 1];
        socket.read_exact(&mut first).await.expect("read");
        assert_eq!(
            first[0], 0x16,
            "the client did not open with a TLS handshake"
        );
        drop(socket);
        assert!(pending.await.expect("join").is_err());
        assert!(
            std::ptr::eq(http.client(), http.client()),
            "the client is rebuilt per call"
        );
    }
}
