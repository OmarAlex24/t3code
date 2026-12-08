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
        fenced: row.get(9).unwrap_or(1),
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

/// TS `peerOrigin`: credentials may go only to `http`/`https` origins, and plain `http` only to
/// this machine or a Tailscale host. Userinfo and control characters never reach an error string.
fn peer_origin(raw: &str) -> Result<String, RpcFailure> {
    if raw.chars().any(char::is_control) || raw.len() > 2048 {
        return Err(link_error(
            "unreachable",
            "That address is not an http or https address.",
        ));
    }
    let parsed = url::Url::parse(raw).map_err(|_| {
        link_error(
            "unreachable",
            "That address is not an http or https address.",
        )
    })?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(link_error(
            "unreachable",
            "That address is not an http or https address.",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(link_error(
            "unreachable",
            "That address is not an http or https address.",
        ));
    }
    if parsed.scheme() == "http" {
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let local = host == "localhost"
            || host == "127.0.0.1"
            || host == "::1"
            || host.ends_with(".localhost");
        let tailnet = host.ends_with(".ts.net");
        if !local && !tailnet {
            return Err(link_error(
                "unreachable",
                "That address is plain http, which would send the link's credentials unencrypted. Use its https address, or its Tailscale address.",
            ));
        }
    }
    Ok(parsed.origin().ascii_serialization())
}

fn epoch_ms(iso: &str) -> i64 {
    DateTimeUtc::parse(iso).map_or(0, DateTimeUtc::epoch_millis)
}

fn peer_value(row: &PeerRow, summary: bool) -> Value {
    let urls = serde_json::from_str(&row.urls_json).unwrap_or_else(|_| json!([]));
    let expires_at = if row.fenced == 1 {
        row.expires_at.clone()
    } else {
        row.linked_at.clone()
    };
    let now = crate::http::now_ms();
    let status = if epoch_ms(&expires_at) <= now {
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
    let now = crate::http::now_ms();
    Ok(
        json!({"links": peer_rows(&ctx).await?.iter().filter(|row| epoch_ms(&row.expires_at) > now).map(|row| json!({"environmentId":row.environment_id,"label":row.label})).collect::<Vec<_>>() }),
    )
}

async fn link(_ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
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
    let access = required(&input, "access", 64)?;
    if !matches!(access.as_str(), "read-only" | "plan" | "auto") {
        return Err(defect(
            "peerLinks.link access must be read-only, plan or auto",
        ));
    }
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

fn http_client() -> Client<HttpConnector, Full<Bytes>> {
    Client::builder(TokioExecutor::new()).build(HttpConnector::new())
}

async fn http_get(url: &str, bearer: Option<&str>) -> Result<(u16, Bytes, hyper::HeaderMap), ()> {
    let mut builder = hyper::Request::builder().method("GET").uri(url);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    builder = builder.header("accept", "application/json");
    let request = builder
        .body(Full::<Bytes>::new(Bytes::new()))
        .map_err(|_| ())?;
    let response = tokio::time::timeout(PEER_TIMEOUT, http_client().request(request))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let limited = http_body_util::Limited::new(response.into_body(), MAX_PEER_BODY_BYTES);
    let collected = tokio::time::timeout(PEER_TIMEOUT, limited.collect())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    Ok((status, collected.to_bytes(), headers))
}

fn record_outcome(
    ctx: Arc<ServerContext>,
    environment_id: String,
    error: Option<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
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
    })
}

/// Resolves a stored unexpired link to the first stored address that still answers as that peer.
async fn resolve_link(
    ctx: &Arc<ServerContext>,
    environment_id: &str,
) -> Result<(PeerRow, String, String), RpcFailure> {
    let Some(row) = peer_row(ctx, environment_id).await? else {
        return Err(unknown_link(environment_id));
    };
    if epoch_ms(&row.expires_at) <= crate::http::now_ms() {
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
        let descriptor_url = format!("{origin}/.well-known/t3/environment");
        let Ok((status, body, _)) = http_get(&descriptor_url, None).await else {
            continue;
        };
        if status != 200 {
            continue;
        }
        let Ok(descriptor) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if descriptor.get("environmentId").and_then(Value::as_str) == Some(environment_id) {
            return Ok((row, origin, token));
        }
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

async fn remote_json(
    ctx: Arc<ServerContext>,
    input: Value,
    route: &str,
) -> Result<Value, RpcFailure> {
    let environment_id = required(&input, "environmentId", 256)?;
    let thread_id = required(&input, "threadId", 256)?;
    let (row, origin, token) =
        resolve_link(&ctx, &environment_id)
            .await
            .map_err(|error| match error {
                RpcFailure::Fail(value) => {
                    let reason = value
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("unreachable");
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("The linked environment did not answer.")
                        .to_owned();
                    thread_read_error(reason, None, message)
                }
                other @ RpcFailure::Die(_) => other,
            })?;
    let scoped = if route == LINK_THREAD_HISTORY_ROUTE {
        required(&input, "cursor", 4096)?
    } else {
        required(&input, "itemId", 256)?
    };
    let scoped_key = if route == LINK_THREAD_HISTORY_ROUTE {
        "cursor"
    } else {
        "item"
    };
    let params = vec![
        ("thread", thread_id.as_str()),
        (scoped_key, scoped.as_str()),
    ];
    let url = format!("{origin}{route}?{}", query_encode(&params));
    let (status, body, _headers) = http_get(&url, Some(&token)).await.map_err(|()| {
        thread_read_error(
            "unreachable",
            Some(&row.label),
            format!("{} did not answer.", row.label),
        )
    })?;
    if status == 200 {
        record_outcome(ctx, environment_id, None);
        return serde_json::from_slice(&body).map_err(|_| {
            thread_read_error(
                "unreachable",
                Some(&row.label),
                format!(
                    "{} answered in a shape this version does not understand.",
                    row.label
                ),
            )
        });
    }
    let refusal = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|body| body.get("error").and_then(Value::as_str).map(str::to_owned));
    let reason = match (status, refusal.as_deref()) {
        (404, _) | (_, Some("thread_not_found")) => "thread_not_found",
        (401 | 403, _) => "unauthorized",
        _ => "unreachable",
    };
    let message = format!("{} refused the thread read ({status}).", row.label);
    record_outcome(
        ctx,
        environment_id,
        (reason != "thread_not_found").then(|| message.clone()),
    );
    Err(thread_read_error(reason, Some(&row.label), message))
}

async fn remote_read(
    ctx: Arc<ServerContext>,
    input: Value,
    history: bool,
) -> Result<Value, RpcFailure> {
    remote_json(
        ctx,
        input,
        if history {
            LINK_THREAD_HISTORY_ROUTE
        } else {
            LINK_THREAD_ITEM_ROUTE
        },
    )
    .await
}

fn subscribe_remote(
    ctx: Arc<ServerContext>,
    input: Value,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> + Send + 'static {
    let start = async move {
        let environment_id = required(&input, "environmentId", 256)?;
        let thread_id = required(&input, "threadId", 256)?;
        let (row, origin, token) = resolve_link(&ctx, &environment_id).await?;
        let url = format!(
            "{origin}{LINK_THREAD_STREAM_ROUTE}?{}",
            query_encode(&[("thread", thread_id.as_str())])
        );
        let mut builder = hyper::Request::builder().method("GET").uri(url);
        builder = builder.header("authorization", format!("Bearer {token}"));
        let request = builder
            .body(Full::<Bytes>::new(Bytes::new()))
            .map_err(|_| {
                thread_read_error(
                    "unreachable",
                    Some(&row.label),
                    "the thread stream request could not be built",
                )
            })?;
        let response = tokio::time::timeout(PEER_TIMEOUT, http_client().request(request))
            .await
            .map_err(|_| {
                thread_read_error(
                    "unreachable",
                    Some(&row.label),
                    format!("{} did not answer.", row.label),
                )
            })?
            .map_err(|_| {
                thread_read_error(
                    "unreachable",
                    Some(&row.label),
                    format!("{} did not answer.", row.label),
                )
            })?;
        if response.status().as_u16() != 200 {
            return Err(thread_read_error(
                "unreachable",
                Some(&row.label),
                format!("{} refused the thread stream.", row.label),
            ));
        }
        record_outcome(ctx, environment_id, None);
        Ok((row.label, response.into_body()))
    };
    futures_util::stream::once(start).flat_map(|started| match started {
        Err(error) => futures_util::stream::once(async move { Err(error) }).boxed(),
        Ok((label, body)) => {
            let state = (String::new(), body.into_data_stream(), false, label);
            futures_util::stream::unfold(
                state,
                |(mut buffered, mut chunks, ended, label)| async move {
                    if ended {
                        return None;
                    }
                    loop {
                        while let Some(position) = buffered.find('\n') {
                            let line = buffered[..position].trim_end_matches('\r').to_owned();
                            buffered.drain(..=position);
                            if let Some(data) = line.strip_prefix("data:") {
                                let data = data.trim_start();
                                if let Ok(value) = serde_json::from_str::<Value>(data) {
                                    return Some((Ok(value), (buffered, chunks, ended, label)));
                                }
                            }
                        }
                        match chunks.next().await {
                            Some(Ok(frame)) => buffered.push_str(&String::from_utf8_lossy(&frame)),
                            Some(Err(_)) | None => {
                                return Some((
                                    Err(thread_read_error(
                                        "unreachable",
                                        Some(&label),
                                        format!("{label} closed the thread stream."),
                                    )),
                                    (buffered, chunks, true, label),
                                ));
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
    let access = required(&input, "access", 64)?;
    if !matches!(access.as_str(), "read-only" | "plan" | "auto") {
        return Err(defect("peerLinks.pairLink access is invalid"));
    }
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

async fn admit(
    state: &LinkHttpState,
    headers: &axum::http::HeaderMap,
    thread: Option<&String>,
) -> Result<String, Response> {
    if headers.contains_key(header::ORIGIN) {
        return Err(refusal(StatusCode::FORBIDDEN, "origin_not_allowed"));
    }
    // Link routes are machine-to-machine peer endpoints: like `/mcp`, they accept only bearer
    // `mcp-client` sessions, never browser cookies or ordinary client bearer credentials.
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_owned)
    else {
        return Err(crate::http::auth_invalid(
            t3_rpc::http_types::EnvironmentAuthInvalidReason::MissingCredential,
        ));
    };
    let verified = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.authenticate_mcp_bearer(&token, crate::http::now_ms())
    })
    .await;
    let Some(Ok(authenticated)) = verified else {
        return Err(crate::http::auth_invalid(
            t3_rpc::http_types::EnvironmentAuthInvalidReason::InvalidCredential,
        ));
    };
    let session = authenticated.session;
    let session_id = session.session_id.clone();
    let peer_label = state
        .ctx
        .pool
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT client_label FROM auth_sessions WHERE session_id = ?1",
                    [session_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?)
        })
        .await
        .ok()
        .flatten()
        .flatten();
    let is_link = session.subject == "mcp-client"
        && peer_label
            .as_deref()
            .is_some_and(|label| label.starts_with("T3 Code · "));
    if !is_link {
        return Err(refusal(StatusCode::FORBIDDEN, "not_a_link_session"));
    }
    let Some(thread_id) = thread else {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid_request"));
    };
    if thread_id.is_empty() || thread_id.len() > 256 || thread_id.chars().any(char::is_control) {
        return Err(refusal(StatusCode::BAD_REQUEST, "invalid_request"));
    }
    Ok(thread_id.clone())
}

fn history_page(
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

async fn snapshot_sequence(ctx: &Arc<ServerContext>, thread_id: &str) -> i64 {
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
    let thread_id = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let Some(cursor) = query.cursor.filter(|cursor| !cursor.is_empty()) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let Ok(projection) = load_projection(&state.ctx, &thread_id).await else {
        return refusal(StatusCode::NOT_FOUND, "thread_not_found");
    };
    match history_page(
        &projection,
        snapshot_sequence(&state.ctx, &thread_id).await,
        &cursor,
    ) {
        Ok(page) => json_response(page),
        Err(response) => response,
    }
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
    let thread_id = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let Some(item_id) = query
        .item
        .filter(|item| !item.is_empty() && item.len() <= 256)
    else {
        return refusal(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let Ok(projection) = load_projection(&state.ctx, &thread_id).await else {
        return refusal(StatusCode::NOT_FOUND, "thread_not_found");
    };
    json_response(json!({"item": projected_item(&projection, &item_id)}))
}

async fn thread_stream(
    State(state): State<LinkHttpState>,
    Query(query): Query<ThreadQuery>,
    request: Request,
) -> Response {
    let thread_id = match admit(&state, request.headers(), query.thread.as_ref()).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let Ok(projection) = load_projection(&state.ctx, &thread_id).await else {
        return refusal(StatusCode::NOT_FOUND, "thread_not_found");
    };
    let sequence = snapshot_sequence(&state.ctx, &thread_id).await;
    let item = json!({
        "kind":"snapshot",
        "snapshotSequence":sequence,
        "projection":projection,
        "historyCursor":Value::Null,
        "hasMoreHistory":false,
        "latestLocalTurnOrdinal":Value::Null,
    });
    let body = format!("data: {item}\n\n");
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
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
