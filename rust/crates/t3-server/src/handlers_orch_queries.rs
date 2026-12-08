//! Wave 4A orchestration query/control RPCs and the `/api/orchestration` HTTP read routes.
//!
//! The RPCs are the read side of `ws.ts`'s orchestration handlers; the HTTP routes are
//! `orchestration-v2/http.ts`. Where this server holds no equivalent subsystem (a live command
//! output hub, provider session teardown, an Antigravity child-work reader) the closest valid
//! answer the contract allows is returned, and the code says so.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use t3_contracts::TrimmedNonEmptyString;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_rpc::http_types::{
    EnvironmentResourceNotFoundError, EnvironmentResourceNotFoundReason, ResourceNotFoundCode,
    ResourceNotFoundTag,
};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::error::SqliteError;
use t3_sqlite::queries::shell::{
    ShellSubscriberOptions, latest_application_sequence, thread_shells,
};

use crate::handlers::ServerContext;

/// `GET /api/orchestration/shell`.
pub const ORCHESTRATION_SHELL_ROUTE: &str = "/api/orchestration/shell";
/// `GET /api/orchestration/threads/:threadId`.
pub const ORCHESTRATION_THREAD_ROUTE: &str = "/api/orchestration/threads/{threadId}";
/// `GET /api/orchestration/threads/:threadId/bounded`.
pub const ORCHESTRATION_THREAD_BOUNDED_ROUTE: &str =
    "/api/orchestration/threads/{threadId}/bounded";
/// `GET /api/orchestration/threads/:threadId/history`.
pub const ORCHESTRATION_THREAD_HISTORY_ROUTE: &str =
    "/api/orchestration/threads/{threadId}/history";
/// `GET /api/orchestration/threads/:threadId/transcript`.
pub const ORCHESTRATION_THREAD_TRANSCRIPT_ROUTE: &str =
    "/api/orchestration/threads/{threadId}/transcript";

/// What the HTTP routes of this module share.
#[derive(Clone)]
struct OrchState {
    ctx: Arc<ServerContext>,
    rpc: t3_rpc::ws::RpcState,
}

/// A fresh 32-hex-character correlation id, like `crate::http`'s private one.
fn trace_id() -> Result<TrimmedNonEmptyString, Response> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| crate::http::internal_error())?;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(hex, "{byte:02x}").map_err(|_| crate::http::internal_error())?;
    }
    hex.parse::<TrimmedNonEmptyString>()
        .map_err(|_| crate::http::internal_error())
}

/// Authenticates the request, decodes the `OrchestrationProtocolHeaders` every
/// `/api/orchestration` endpoint declares, then requires the orchestration read scope, in the
/// order `orchestration-v2/http.ts` runs them.
async fn authorized(rpc: &t3_rpc::ws::RpcState, headers: HeaderMap) -> Result<(), Response> {
    let protocol = headers
        .get(t3_contracts::environment::ORCHESTRATION_PROTOCOL_HEADER)
        .map(axum::http::HeaderValue::as_bytes);
    let (session, _method) = match crate::http::authenticated(&rpc.auth, headers.clone()).await {
        Ok(authenticated) => authenticated,
        Err(response) => return Err(response),
    };
    if protocol != Some(t3_contracts::environment::ORCHESTRATION_PROTOCOL_VERSION_TEXT.as_bytes()) {
        return Err(crate::http::bad_request(
            "the x-t3-orchestration-protocol header must be 2",
        ));
    }
    if !session
        .scopes
        .contains(&AuthEnvironmentScope::OrchestrationRead)
    {
        return Err(crate::http::scope_required(
            AuthEnvironmentScope::OrchestrationRead,
        ));
    }
    Ok(())
}

/// TS `failEnvironmentNotFound("thread_not_found")`: a thread this environment holds no row for.
fn thread_not_found() -> Response {
    let Ok(trace_id) = trace_id() else {
        return crate::http::internal_error();
    };
    let mut response = (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(EnvironmentResourceNotFoundError {
            tag: ResourceNotFoundTag::Tag,
            code: ResourceNotFoundCode::NotFound,
            reason: EnvironmentResourceNotFoundReason::ThreadNotFound,
            trace_id,
        }),
    )
        .into_response();
    crate::http::credential_headers(&mut response);
    response
}

/// A JSON body with the credential-free cache headers of `crate::http::json_response`.
fn json_response(body: Value) -> Response {
    crate::http::json_response(body)
}

/// Whether the projection holds a thread row, so a missing thread is a 404 and not a read defect.
fn thread_exists(conn: &rusqlite::Connection, thread_id: &str) -> Result<bool, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 LIMIT 1",
    )?;
    stmt.exists([thread_id]).map_err(SqliteError::Sqlite)
}

/// The `resumeFrom` answer: `true` when the socket can replay from the cursor the client holds.
async fn shell_resumable(ctx: &ServerContext, resume_from: Option<&str>) -> bool {
    let Some(resume_from) = resume_from else {
        return false;
    };
    // `Number.isSafeInteger(resumeFrom) && resumeFrom >= 0`, as `answerShellSnapshot` checks it.
    let Ok(cursor) = resume_from.trim().parse::<i64>() else {
        return false;
    };
    if cursor < 0 {
        return false;
    }
    let Some(head) = ctx.shell_bus.head_sequence().await else {
        return false;
    };
    // This port keeps no payload-bounded replay budget, so only a cursor at the head — the one
    // case `canResumeShellFrom` answers without reading replay stats — is treated as resumable.
    head == cursor
}

/// `GET /api/orchestration/shell`: the `OrchestrationV2ShellHttpSnapshot`, or `{ resumable: true }`.
async fn shell_snapshot(
    State(state): State<OrchState>,
    headers: HeaderMap,
    Query(query): Query<t3_rpc::http_types::EnvironmentOrchestrationShellSnapshotQuery>,
) -> Response {
    if let Err(response) = authorized(&state.rpc, headers).await {
        return response;
    }
    if shell_resumable(&state.ctx, query.resume_from.as_deref()).await {
        return json_response(json!({ "resumable": true }));
    }
    let options = ShellSubscriberOptions {
        omit_idle_subagents: query.omit_idle_subagents.as_deref() == Some("1"),
        omit_older_settled: query.omit_older_settled.as_deref() == Some("1"),
    };
    let Ok(snapshot) = crate::handlers::subscribe_shell_snapshot(&state.ctx, options).await else {
        return crate::http::internal_error();
    };
    // The socket item wraps the snapshot; the HTTP route answers the snapshot itself.
    let Some(mut snapshot) = snapshot.get("snapshot").and_then(Value::as_object).cloned() else {
        return crate::http::internal_error();
    };
    let projects = snapshot
        .get("projects")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    snapshot.insert(
        "projectIdentities".to_owned(),
        Value::String(project_identities_digest(&projects)),
    );
    json_response(Value::Object(snapshot))
}

/// `ShellStream.projectIdentitiesDigest`: sha256 over each project's `[id, identity]`, base64url.
fn project_identities_digest(projects: &[Value]) -> String {
    let mut hash = Sha256::new();
    for project in projects {
        let id = project.get("id").cloned().unwrap_or(Value::Null);
        let identity = project
            .get("repositoryIdentity")
            .cloned()
            .unwrap_or(Value::Null);
        hash.update(Value::Array(vec![id, identity]).to_string().as_bytes());
    }
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

/// `GET /api/orchestration/threads/:threadId`.
async fn thread_snapshot_route(
    State(state): State<OrchState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
) -> Response {
    if let Err(response) = authorized(&state.rpc, headers).await {
        return response;
    }
    let Ok(exists) = state
        .ctx
        .pool
        .read({
            let thread_id = thread_id.clone();
            move |conn| thread_exists(conn, &thread_id)
        })
        .await
    else {
        return crate::http::internal_error();
    };
    if !exists {
        return thread_not_found();
    }
    let Ok(projection) = crate::handlers::load_projection(&state.ctx, &thread_id).await else {
        return crate::http::internal_error();
    };
    let Ok(sequence) = shell_sequence(&state.ctx).await else {
        return crate::http::internal_error();
    };
    json_response(json!({
        "snapshotSequence": sequence,
        "projection": projection,
    }))
}

/// The snapshot sequence every thread read reports: the thread application events' high water.
async fn shell_sequence(ctx: &ServerContext) -> Result<i64, SqliteError> {
    ctx.pool
        .read(|conn| latest_application_sequence(conn))
        .await
}

/// The thread's projection, or `None` when this server holds no row for it.
async fn projection_or_none(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<Option<Value>, SqliteError> {
    let owned = thread_id.to_owned();
    ctx.pool
        .read(move |conn| {
            t3_sqlite::queries::thread_detail::load_thread_projection(
                conn,
                &owned,
                t3_sqlite::queries::thread_detail::MissingForkSource::Fail,
            )
        })
        .await
        .map(|projection| projection.map(Value::Object))
}

/// The thread's newest turn-item ordinal, `computeLatestLocalTurnOrdinal`.
fn latest_local_turn_ordinals(projection: &Value) -> Option<i64> {
    projection
        .get("turnItems")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|item| item.get("ordinal").and_then(Value::as_i64))
        .max()
}

/// `GET /api/orchestration/threads/:threadId/bounded`.
async fn thread_bounded_snapshot(
    State(state): State<OrchState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Query(query): Query<t3_rpc::http_types::EnvironmentOrchestrationThreadBoundedSnapshotQuery>,
) -> Response {
    if let Err(response) = authorized(&state.rpc, headers).await {
        return response;
    }
    let Ok(Some(projection)) = projection_or_none(&state.ctx, &thread_id).await else {
        return thread_not_found();
    };
    let Ok(sequence) = shell_sequence(&state.ctx).await else {
        return crate::http::internal_error();
    };
    // This server keeps the whole timeline in one projection, so the bounded window is the whole
    // projection: no cursor, nothing left behind, and no compaction the client opted into.
    let _ = query;
    json_response(json!({
        "snapshotSequence": sequence,
        "projection": projection,
        "historyCursor": Value::Null,
        "hasMoreHistory": false,
        "latestLocalTurnOrdinal": latest_local_turn_ordinals(&projection),
    }))
}

/// `OrchestrationV2ThreadHistoryQuery`, decoded leniently: the scope and thread checks of the TS
/// handler come before its cursor, so a bad cursor must not be rejected by extraction first.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadHistoryQuery {
    /// The cursor of rows the client already holds.
    #[serde(default)]
    cursor: Option<String>,
    /// Page up to this entry id; this port answers the whole timeline either way.
    #[serde(default)]
    through_entry_id: Option<Value>,
    /// Which view to page; both views read the same timeline here.
    #[serde(default)]
    view: Option<String>,
    /// Detached work; no detached work exists in this port.
    #[serde(default)]
    detach: Option<String>,
    /// Deferred work; no deferral exists in this port.
    #[serde(default)]
    defer_work: Option<String>,
    /// `1` answers the page with an id table; this port's items carry no shared ids.
    #[serde(default)]
    compact_ids: Option<String>,
}

/// TS `THREAD_HISTORY_CURSOR_MAX_LENGTH`.
const THREAD_HISTORY_CURSOR_MAX_LENGTH: usize = 4_096;

/// TS `decodeThreadHistoryCursor`'s shape check: base64url JSON `{ v: 1, seq, st, si, p, o?,
/// inclusive? }` with non-negative integer positions and non-empty ids.
fn is_valid_thread_history_cursor(cursor: &str) -> bool {
    if cursor.is_empty() || cursor.len() > THREAD_HISTORY_CURSOR_MAX_LENGTH {
        return false;
    }
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(cursor.trim_end_matches('=')) else {
        return false;
    };
    let Ok(Value::Object(parsed)) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let non_negative_int = |key: &str| parsed.get(key).and_then(Value::as_u64).is_some();
    let non_empty_string = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
    };
    parsed.get("v").and_then(Value::as_i64) == Some(1)
        && non_negative_int("seq")
        && non_empty_string("st")
        && non_empty_string("si")
        && non_negative_int("p")
        && (!parsed.contains_key("o") || non_negative_int("o"))
        && parsed.get("inclusive").is_none_or(Value::is_boolean)
}

/// TS `failEnvironmentInvalidRequest("invalid_history_cursor")`: HTTP 400.
fn invalid_history_cursor() -> Response {
    let Ok(trace_id) = trace_id() else {
        return crate::http::internal_error();
    };
    let mut response = (
        axum::http::StatusCode::BAD_REQUEST,
        axum::Json(t3_rpc::http_types::EnvironmentRequestInvalidError {
            tag: t3_rpc::http_types::RequestInvalidTag::Tag,
            code: t3_rpc::http_types::RequestInvalidCode::InvalidRequest,
            reason: t3_rpc::http_types::EnvironmentRequestInvalidReason::InvalidHistoryCursor,
            trace_id,
        }),
    )
        .into_response();
    crate::http::credential_headers(&mut response);
    response
}

/// `GET /api/orchestration/threads/:threadId/history`.
async fn thread_history_page(
    State(state): State<OrchState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
    Query(query): Query<ThreadHistoryQuery>,
) -> Response {
    if let Err(response) = authorized(&state.rpc, headers).await {
        return response;
    }
    if !query
        .cursor
        .as_deref()
        .is_some_and(is_valid_thread_history_cursor)
    {
        return invalid_history_cursor();
    }
    // A well-formed cursor is accepted, but this server pages nothing: the whole visible timeline
    // is answered, whichever entry, view or compaction the client asked for.
    let _ = (
        &query.through_entry_id,
        &query.view,
        &query.detach,
        &query.defer_work,
        &query.compact_ids,
    );
    let Ok(Some(projection)) = projection_or_none(&state.ctx, &thread_id).await else {
        return thread_not_found();
    };
    let Ok(sequence) = shell_sequence(&state.ctx).await else {
        return crate::http::internal_error();
    };
    // Paging needs no stored cursor here, so a page answers the thread's whole visible timeline
    // with no cursor left to follow.
    let items = projection
        .get("visibleTurnItems")
        .cloned()
        .unwrap_or_else(|| json!([]));
    json_response(json!({
        "snapshotSequence": sequence,
        "items": items,
        "nextCursor": Value::Null,
        "hasMoreHistory": false,
    }))
}

/// `GET /api/orchestration/threads/:threadId/transcript`.
async fn thread_transcript(
    State(state): State<OrchState>,
    headers: HeaderMap,
    Path(thread_id): Path<String>,
) -> Response {
    if let Err(response) = authorized(&state.rpc, headers).await {
        return response;
    }
    let Ok(Some(projection)) = projection_or_none(&state.ctx, &thread_id).await else {
        return thread_not_found();
    };
    let thread = projection.get("thread").cloned().unwrap_or(Value::Null);
    json_response(json!({
        "threadId": thread_id,
        "title": thread.get("title").cloned().unwrap_or(Value::Null),
        "updatedAt": thread.get("updatedAt").cloned().unwrap_or(Value::Null),
        "items": projection.get("visibleTurnItems").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// This module's authenticated HTTP routes.
pub fn routes(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = OrchState { ctx, rpc };
    axum::Router::new()
        .route(ORCHESTRATION_SHELL_ROUTE, get(shell_snapshot))
        .route(ORCHESTRATION_THREAD_ROUTE, get(thread_snapshot_route))
        .route(
            ORCHESTRATION_THREAD_BOUNDED_ROUTE,
            get(thread_bounded_snapshot),
        )
        .route(ORCHESTRATION_THREAD_HISTORY_ROUTE, get(thread_history_page))
        .route(
            ORCHESTRATION_THREAD_TRANSCRIPT_ROUTE,
            get(thread_transcript),
        )
        .with_state(state)
}

// ── RPC payloads ─────────────────────────────────────────────────────

/// `{ threadId }`, the input of the single-thread reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadIdPayload {
    /// The thread to read.
    thread_id: String,
}

/// `{ threadIds }`, the input of the batched reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadIdsPayload {
    /// The threads to read.
    thread_ids: Vec<String>,
}

/// `{ worktreePath }`: `OrchestrationV2GetWorktreeThreadIdsInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreePathPayload {
    /// The checkout path to match.
    worktree_path: String,
}

/// `OrchestrationV2GetTurnItemInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnItemPayload {
    /// The thread that holds the item.
    thread_id: String,
    /// The item to read.
    item_id: String,
    /// A revision the client holds; this server has no revision table, so it is unread.
    #[serde(default)]
    revision: Option<String>,
}

/// `OrchestrationV2ForceStopThreadInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForceStopThreadPayload {
    /// The thread whose agent the user wants stopped.
    thread_id: String,
    /// The run the user saw ignore Stop; a newer run refuses the request.
    #[serde(default)]
    run_id: Option<String>,
}

/// `OrchestrationV2OlderSettledCursor`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OlderSettledCursor {
    /// Settle time the page starts below, an `IsoDateTime`.
    #[serde(deserialize_with = "iso_date_time")]
    settled_at: String,
    /// With the settle time, the id the page continues after.
    #[serde(default)]
    thread_id: Option<String>,
}

/// `OrchestrationV2GetOlderSettledThreadsInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OlderSettledThreadsPayload {
    /// Where the page starts.
    before: OlderSettledCursor,
    /// Every project when absent.
    #[serde(default)]
    project_ids: Option<Vec<String>>,
    /// `0` reads only the counts; the contract bounds it to `0..=50`.
    #[serde(deserialize_with = "older_settled_limit")]
    limit: i64,
}

/// `Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 50 }))`.
fn older_settled_limit<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let limit = i64::deserialize(deserializer)?;
    if (0..=50).contains(&limit) {
        Ok(limit)
    } else {
        Err(serde::de::Error::custom(format!(
            "limit {limit} is outside 0..=50"
        )))
    }
}

/// `IsoDateTime`: a string `DateTimeUtc` parses.
fn iso_date_time<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    t3_contracts::DateTimeUtc::parse(&text)
        .map_err(|_| serde::de::Error::custom("settledAt is not an ISO date-time"))?;
    Ok(text)
}

/// `OrchestrationV2SearchThreadInput`, where only the keys this search reads are decoded.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchThreadPayload {
    /// The thread to search.
    thread_id: String,
    /// The query to find, a case-insensitive substring of a message text.
    query: String,
    /// The match to open; absent opens the first.
    #[serde(default)]
    index: Option<i64>,
    /// Wraps the requested index by this many matches.
    #[serde(default)]
    offset: Option<i64>,
    /// The entry and occurrence to open, when the client holds neither an index nor a count.
    #[serde(default)]
    start: Option<SearchThreadStart>,
}

/// The `start` of `OrchestrationV2SearchThreadInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchThreadStart {
    /// The entry the client wants to open.
    entry_id: String,
    /// Which occurrence within that entry.
    occurrence: i64,
}

/// `OrchestrationV2SearchThreadsInput`, where the extra keys are decoded unread.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchThreadsPayload {
    /// The query, at least two characters.
    query: String,
    /// How many matches to answer; 50 when absent.
    #[serde(default)]
    limit: Option<i64>,
    /// Older settled rows the client wants; this port answers only message matches.
    #[serde(default)]
    older_settled_before: Option<Value>,
    /// Project ids to scope the search to.
    #[serde(default)]
    project_ids: Option<Vec<String>>,
    /// The client's name for this environment, which its own ranking also matches.
    #[serde(default)]
    environment_label: Option<String>,
    /// Skips message search; with no message index a titles-only search matches nothing.
    #[serde(default)]
    titles_only: Option<bool>,
}

/// `OrchestrationV2SubscribeCommandOutputInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeCommandOutputPayload {
    /// The thread that holds the command.
    thread_id: String,
    /// The command's turn item id.
    item_id: String,
}

/// The `orchestration.getThreadFamily` failure message of `ws.ts`.
fn shell_snapshot_failure(message: &str, error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetShellSnapshotError",
        "message": message,
        "cause": { "message": error.to_string() },
    }))
}

/// A thread read that this server cannot serve because its projection is missing.
fn projection_failure(thread_id: &str, message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetThreadProjectionError",
        "threadId": thread_id,
        "message": message,
    }))
}

/// The thread ids of a family: the requested thread's `lineage.rootThreadId` family, in the order
/// `readShellSnapshotRows` reads it. An unknown thread has no family.
fn family_thread_ids(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Result<Vec<String>, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT json_extract(payload_json, '$.lineage.rootThreadId') \
         FROM orchestration_v2_projection_threads WHERE thread_id = ?1 LIMIT 1",
    )?;
    let root: Option<Option<String>> = stmt.query_row([thread_id], |row| row.get(0)).ok();
    let Some(root) = root.and_then(|root| root.filter(|root| !root.is_empty())) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(
        "SELECT thread_id FROM orchestration_v2_projection_threads \
         WHERE deleted_at IS NULL \
           AND json_extract(payload_json, '$.lineage.rootThreadId') = ?1 \
         ORDER BY updated_at ASC, thread_id ASC",
    )?;
    let rows = stmt
        .query_map([&root], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

/// `orchestration.getThreadFamily`: the shell rows of the thread's family.
async fn get_thread_family(
    ctx: &ServerContext,
    payload: ThreadIdPayload,
) -> Result<Value, RpcFailure> {
    let owned = payload.thread_id.clone();
    let read = ctx.pool.read(move |conn| {
        let ids = family_thread_ids(conn, &owned)?;
        let shells = thread_shells(conn, &ids)?;
        Ok((latest_application_sequence(conn)?, shells))
    });
    match read.await {
        Ok((snapshot_sequence, threads)) => {
            Ok(json!({ "snapshotSequence": snapshot_sequence, "threads": threads }))
        }
        Err(error) => Err(shell_snapshot_failure(
            "Failed to load the thread family",
            &error,
        )),
    }
}

/// The thread ids on a worktree path, archived ones included, like `readOmittableShellRows`.
fn worktree_thread_ids(
    conn: &rusqlite::Connection,
    worktree_path: &str,
) -> Result<Vec<String>, SqliteError> {
    let mut stmt = conn.prepare(
        // The same normalization as `worktreePath = ?` in `readShellSnapshotRows`.
        "SELECT thread_id FROM orchestration_v2_projection_threads \
         WHERE deleted_at IS NULL \
           AND CASE WHEN json_valid(payload_json) \
             THEN lower(rtrim(replace(trim(json_extract(payload_json, '$.worktreePath')), '\\', '/'), '/')) \
           END = lower(rtrim(replace(trim(?1), '\\', '/'), '/')) \
         ORDER BY updated_at ASC, thread_id ASC",
    )?;
    let rows = stmt
        .query_map([worktree_path], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

/// `orchestration.getWorktreeThreadIds`.
async fn get_worktree_thread_ids(
    ctx: &ServerContext,
    payload: WorktreePathPayload,
) -> Result<Value, RpcFailure> {
    let owned = payload.worktree_path.clone();
    let ids = ctx
        .pool
        .read(move |conn| worktree_thread_ids(conn, &owned))
        .await;
    match ids {
        Ok(ids) => Ok(json!({ "threadIds": ids })),
        Err(error) => Err(shell_snapshot_failure(
            "Failed to load the worktree's threads",
            &error,
        )),
    }
}

/// `orchestration.getThreadLinkMetadata`: each thread's title and project.
async fn get_thread_link_metadata(
    ctx: &ServerContext,
    payload: ThreadIdsPayload,
) -> Result<Value, RpcFailure> {
    let ids = payload.thread_ids.clone();
    let read = ctx.pool.read(move |conn| {
        let mut out = Map::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let list = id_list(&ids)?;
        let mut stmt = conn.prepare(
            "SELECT thread_id, title, project_id FROM orchestration_v2_projection_threads \
             WHERE deleted_at IS NULL AND thread_id IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = stmt
            .query_map([&list], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
        for (thread_id, title, project_id) in rows {
            let mut metadata = Map::new();
            metadata.insert("title".to_owned(), Value::String(title));
            metadata.insert("projectId".to_owned(), Value::String(project_id));
            out.insert(thread_id, Value::Object(metadata));
        }
        Ok(out)
    });
    match read.await {
        Ok(metadata) => Ok(Value::Object(metadata)),
        Err(error) => Err(shell_snapshot_failure(
            "Failed to load thread link metadata",
            &error,
        )),
    }
}

/// The `json_each` list of an id list.
fn id_list(ids: &[String]) -> Result<String, SqliteError> {
    serde_json::to_string(ids).map_err(|source| SqliteError::InvalidJson {
        column: "threadIds".to_owned(),
        source,
    })
}

/// `orchestration.getOlderSettledThreads`: a page of settled threads below a cursor, and the
/// per-project counts a `limit: 0` read asks for.
async fn get_older_settled_threads(
    ctx: &ServerContext,
    payload: OlderSettledThreadsPayload,
) -> Result<Value, RpcFailure> {
    let before = payload.before.clone();
    let project_ids = payload.project_ids.clone();
    let limit = payload.limit;
    let read = ctx.pool.read(move |conn| {
        let listed = older_settled_listing(conn, &before, project_ids.as_deref(), limit)?;
        let shells = if listed.0.is_empty() {
            Vec::new()
        } else {
            thread_shells(conn, &listed.0)?
        };
        let order: Map<String, Value> = listed
            .0
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), Value::from(index)))
            .collect();
        let mut threads: Vec<(i64, usize, Value)> = shells
            .into_iter()
            .enumerate()
            .map(|(index, shell)| (order_key(&order, &shell), index, shell))
            .collect::<Vec<(i64, usize, Value)>>();
        threads.sort_by_key(|(key, index, _)| (*key, *index));
        let threads: Vec<Value> = threads.into_iter().map(|(_, _, shell)| shell).collect();
        Ok((latest_application_sequence(conn)?, threads, listed.1))
    });
    match read.await {
        Ok((snapshot_sequence, threads, counts)) => Ok(json!({
            "snapshotSequence": snapshot_sequence,
            "threads": threads,
            "counts": counts,
        })),
        Err(error) => Err(shell_snapshot_failure(
            "Failed to load older settled threads",
            &error,
        )),
    }
}

/// One listed thread's position in the listed order, for sorting the shells back into it.
fn order_key(order: &Map<String, Value>, shell: &Value) -> i64 {
    let Some(id) = shell.get("id").and_then(Value::as_str) else {
        return i64::MAX;
    };
    order.get(id).and_then(Value::as_i64).unwrap_or(i64::MAX)
}

/// The settled threads below a cursor, as `(threadIds, counts)`.
fn older_settled_listing(
    conn: &rusqlite::Connection,
    before: &OlderSettledCursor,
    project_ids: Option<&[String]>,
    limit: i64,
) -> Result<(Vec<String>, Vec<Value>), SqliteError> {
    let older = "SELECT t.thread_id, t.project_id, \
        json_extract(t.payload_json, '$.settledAt') AS settled_at \
      FROM orchestration_v2_projection_threads t \
      WHERE t.deleted_at IS NULL AND t.archived_at IS NULL \
        AND json_extract(t.payload_json, '$.lineage.relationshipToParent') IS NOT 'subagent' \
        AND json_extract(t.payload_json, '$.lineage.sideChat') IS NOT 1 \
        AND json_type(t.payload_json, '$.delegatedFrom') IS NOT 'object' \
        AND json_extract(t.payload_json, '$.settledOverride') = 'settled' \
        AND json_extract(t.payload_json, '$.settledAt') IS NOT NULL \
        AND (?3 IS NULL OR t.project_id IN (SELECT value FROM json_each(?3)))";
    // Every caller value is a bound parameter: ?1 settle time, ?2 cursor id, ?3 project list,
    // ?4 page size.
    let below_cursor = "(older.settled_at < ?1 \
        OR (?2 IS NOT NULL AND older.settled_at = ?1 AND older.thread_id > ?2))";
    let list = project_ids
        .filter(|ids| !ids.is_empty())
        .map(id_list)
        .transpose()?;
    let cursor_id = before.thread_id.as_deref();
    let mut counts = Vec::new();
    let mut thread_ids = Vec::new();
    if limit == 0 {
        let sql = format!(
            "WITH older AS ({older}) \
             SELECT older.project_id, COUNT(*) AS count FROM older WHERE {below_cursor} \
             GROUP BY older.project_id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(
                rusqlite::params![before.settled_at, cursor_id, list],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<(String, i64)>>>()?;
        for (project_id, count) in rows {
            counts.push(json!({ "projectId": project_id, "count": count }));
        }
    } else {
        let sql = format!(
            "WITH older AS ({older}) \
             SELECT older.thread_id FROM older WHERE {below_cursor} \
             ORDER BY older.settled_at DESC, older.thread_id ASC LIMIT ?4"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(
                rusqlite::params![before.settled_at, cursor_id, list, limit],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        thread_ids = rows;
    }
    Ok((thread_ids, counts))
}

/// `orchestration.getTurnItem`: one item of the thread's projection.
async fn get_turn_item(ctx: &ServerContext, payload: TurnItemPayload) -> Result<Value, RpcFailure> {
    let thread_id = payload.thread_id.clone();
    let item_id = payload.item_id.clone();
    // A revision names a projection revision this server does not record.
    let _ = payload.revision;
    let Some(projection) = projection_or_none(ctx, &thread_id)
        .await
        .map_err(|error| projection_failure(&thread_id, &error.to_string()))?
    else {
        return Err(projection_failure(&thread_id, "Failed to load turn item"));
    };
    let item = projection
        .get("turnItems")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(item_id.as_str()))
        })
        .cloned();
    Ok(json!({ "item": item.unwrap_or(Value::Null) }))
}

/// One searchable message: its entry id, its run and its text.
struct FindDocument {
    /// The entry the client navigates by: the message id of a message, else the item id.
    entry_id: String,
    /// The run that produced the item.
    run_id: Value,
    /// How many times the query occurs in the text.
    count: i64,
}

/// The thread's message documents, in the projection's order, with their match counts.
fn find_documents(projection: &Value, query: &str) -> Vec<FindDocument> {
    let needle = query.to_lowercase();
    projection
        .get("visibleTurnItems")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let item = row.get("item")?;
                    let text = match item.get("type").and_then(Value::as_str) {
                        Some("user_message" | "assistant_message") => {
                            item.get("text").and_then(Value::as_str)?
                        }
                        Some("proposed_plan") => item.get("markdown").and_then(Value::as_str)?,
                        _ => return None,
                    };
                    let entry_id = item
                        .get("messageId")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("id").and_then(Value::as_str))?;
                    Some(FindDocument {
                        entry_id: entry_id.to_owned(),
                        run_id: item.get("runId").cloned().unwrap_or(Value::Null),
                        count: count_occurrences(&text.to_lowercase(), &needle),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Non-overlapping case-insensitive occurrences of `needle` in `haystack`.
fn count_occurrences(haystack: &str, needle: &str) -> i64 {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut rest = haystack;
    while let Some(at) = rest.find(needle) {
        count += 1;
        rest = &rest[at + needle.len()..];
    }
    count
}

/// `orchestration.searchThread`: the thread's find result for one query.
async fn search_thread(
    ctx: &ServerContext,
    payload: SearchThreadPayload,
) -> Result<Value, RpcFailure> {
    let thread_id = payload.thread_id.clone();
    let Some(projection) = projection_or_none(ctx, &thread_id)
        .await
        .map_err(|error| search_thread_failure(&error))?
    else {
        return Err(search_thread_failure(&projection_missing(&thread_id)));
    };
    let sequence = shell_sequence(ctx)
        .await
        .map_err(|error| search_thread_failure(&error))?;
    let documents = find_documents(&projection, &payload.query);
    let total_matches: i64 = documents.iter().map(|document| document.count).sum();
    let active_index = search_active_index(&documents, &payload, total_matches);
    let selected = search_selection(&documents, active_index);
    let navigation = search_navigation(&documents, selected);
    let match_ = selected.map(|(position, occurrence)| {
        let document = &documents[position];
        json!({
            "entryId": document.entry_id,
            "runId": document.run_id,
            "occurrence": occurrence,
        })
    });
    Ok(json!({
        "snapshotSequence": sequence,
        "totalMatches": total_matches,
        "activeIndex": active_index,
        "match": match_.unwrap_or(Value::Null),
        "navigation": navigation,
    }))
}

/// The match a find result opens: the requested index, or the one `start` names, wrapped by the
/// client's offset.
fn search_active_index(
    documents: &[FindDocument],
    payload: &SearchThreadPayload,
    total_matches: i64,
) -> i64 {
    // `activeIndex` is a `NonNegativeInt`, so a search with no matches answers 0.
    if total_matches <= 0 {
        return 0;
    }
    let start_index = match (payload.index, payload.start.as_ref()) {
        (Some(index), _) => index.max(0),
        (None, Some(start)) => documents
            .iter()
            .position(|document| document.entry_id == start.entry_id)
            .map_or(0, |position| {
                let before = documents[..position]
                    .iter()
                    .fold(0_i64, |sum, document| sum.saturating_add(document.count));
                let occurrence = start.occurrence.max(0);
                let requested = before.saturating_add(occurrence.min(documents[position].count));
                if requested >= total_matches {
                    0
                } else {
                    requested
                }
            }),
        (None, None) => 0,
    };
    if payload.index.is_none() {
        // Widened so a client offset near `i64::MAX` wraps instead of overflowing.
        let offset = i128::from(payload.offset.unwrap_or(0));
        let wrapped = (i128::from(start_index) + offset).rem_euclid(i128::from(total_matches));
        i64::try_from(wrapped).unwrap_or(0)
    } else {
        start_index.min(total_matches - 1)
    }
}

/// The document and occurrence a match index lands on.
fn search_selection(documents: &[FindDocument], active_index: i64) -> Option<(usize, i64)> {
    let mut occurrence = active_index;
    for (position, document) in documents.iter().enumerate() {
        if occurrence < document.count {
            return Some((position, occurrence));
        }
        occurrence -= document.count;
    }
    None
}

/// The entries a navigation shows: all of them up to 17, then a 17-entry window over the selected
/// one, like `ThreadFind`'s navigation.
fn search_navigation(documents: &[FindDocument], selected: Option<(usize, i64)>) -> Vec<Value> {
    let mut start = 0;
    let entries: Vec<(String, Value, i64, i64)> = documents
        .iter()
        .filter(|document| document.count > 0)
        .map(|document| {
            let entry = (
                document.entry_id.clone(),
                document.run_id.clone(),
                start,
                document.count,
            );
            start += document.count;
            entry
        })
        .collect();
    let window = if entries.len() > 17 {
        let selected_entry = selected.map(|(position, _)| documents[position].entry_id.as_str());
        let selected_index = selected_entry
            .and_then(|entry_id| entries.iter().position(|(id, _, _, _)| id == entry_id))
            .unwrap_or(0);
        let count = entries.len();
        (0..17)
            .map(|step| {
                let index = ((selected_index + step) % count).min(count.saturating_sub(1));
                entries[index].clone()
            })
            .collect::<Vec<(String, Value, i64, i64)>>()
    } else {
        entries
    };
    window
        .iter()
        .map(|(entry_id, run_id, start_index, count)| {
            json!({
                "entryId": entry_id,
                "runId": run_id,
                "startIndex": start_index,
                "count": count,
            })
        })
        .collect()
}

/// `OrchestrationV2SearchThreadError`.
fn search_thread_failure(error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2SearchThreadError",
        "cause": { "message": error.to_string() },
    }))
}

/// The failure of a thread with no projection row.
fn projection_missing(thread_id: &str) -> SqliteError {
    SqliteError::InvalidColumn {
        column: "thread_id".to_owned(),
        reason: format!("no orchestration projection exists for this thread {thread_id}"),
    }
}

/// `orchestration.searchThreads`: message matches of the query, ranked newest first.
async fn search_threads(
    ctx: &ServerContext,
    payload: SearchThreadsPayload,
) -> Result<Value, RpcFailure> {
    let query = payload.query.clone();
    let limit = payload.limit.unwrap_or(50);
    // `OrchestrationSearchThreadsInput` bounds the query to 2..=200 characters and the limit to
    // 1..=50; the transport's decode reports a payload outside them, so a handler check reports
    // the same way.
    let trimmed = query.trim();
    let length = trimmed.chars().count();
    if !(2..=200).contains(&length) || !(1..=50).contains(&limit) {
        return Err(RpcFailure::Die(Value::String(
            "orchestration.searchThreads: the query is 2..=200 characters and the limit 1..=50"
                .to_owned(),
        )));
    }
    // TS skips message search for title-only pickers; clients rank titles from their own shell.
    if payload.titles_only == Some(true) {
        return Ok(json!({ "matches": [] }));
    }
    // This server ranks no older settled titles, so `olderSettledBefore` and `environmentLabel`
    // are decoded unread and add no rows.
    let _ = (payload.older_settled_before, payload.environment_label);
    let projects = payload
        .project_ids
        .filter(|ids| !ids.is_empty())
        .map(|ids| id_list(&ids))
        .transpose()
        .map_err(|error| RpcFailure::Die(Value::String(error.to_string())))?;
    let owned_query = trimmed.to_owned();
    let read = ctx
        .pool
        .read(move |conn| message_search_matches(conn, &owned_query, projects.as_deref(), limit));
    match read.await {
        Ok(matches) => Ok(json!({ "matches": matches })),
        Err(error) => Err(RpcFailure::Fail(json!({
            "_tag": "OrchestrationSearchThreadsError",
            "message": "Failed to search threads",
            "cause": { "message": error.to_string() },
        }))),
    }
}

/// The newest matching messages, as `OrchestrationThreadSearchMatch` rows.
fn message_search_matches(
    conn: &rusqlite::Connection,
    query: &str,
    projects: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, SqliteError> {
    let needle = query.to_lowercase();
    let pattern = like_pattern(&needle);
    let mut stmt = conn.prepare(
        "SELECT threads.thread_id, threads.project_id, messages.message_id, messages.role, \
            messages.created_at, json_extract(messages.payload_json, '$.text') \
         FROM orchestration_v2_projection_messages messages \
         INNER JOIN orchestration_v2_projection_threads threads ON threads.thread_id = messages.thread_id \
         WHERE threads.deleted_at IS NULL AND messages.payload_json LIKE ?1 ESCAPE '\\' \
           AND (?2 IS NULL OR threads.project_id IN (SELECT value FROM json_each(?2))) \
         ORDER BY messages.created_at DESC, messages.message_id DESC LIMIT 500",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![pattern, projects], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, String, String, String, Option<String>)>>>(
        )?;
    let mut matches = Vec::new();
    for (thread_id, project_id, message_id, role, created_at, text) in rows {
        let Some(text) = text else {
            continue;
        };
        if !text.to_lowercase().contains(&needle) {
            continue;
        }
        matches.push(json!({
            "threadId": thread_id,
            "projectId": project_id,
            "source": if role == "user" { "user" } else { "assistant" },
            "snippet": snippet(&text, &needle),
            "messageCreatedAt": created_at,
            "hits": 1,
            "messageId": message_id,
        }));
        if i64::try_from(matches.len()).unwrap_or(0) >= limit {
            break;
        }
    }
    Ok(matches)
}

/// A `LIKE` pattern for a literal substring, escaping the pattern's own characters.
fn like_pattern(needle: &str) -> String {
    let mut pattern = String::with_capacity(needle.len() + 2);
    pattern.push('%');
    for character in needle.chars() {
        if matches!(character, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// A snippet around the first match, at most 240 characters, like `buildSearchSnippet`.
fn snippet(text: &str, needle: &str) -> String {
    // Lowercasing can change a character's byte length (`İ` becomes three bytes), so the match
    // offset in the lowered text is mapped back to the original character it came from.
    let mut lowered = String::with_capacity(text.len());
    let mut origins: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (byte, ch) in text.char_indices() {
        origins.push((lowered.len(), byte));
        lowered.extend(ch.to_lowercase());
    }
    let matched = lowered.find(needle).unwrap_or(0);
    let at = origins
        .partition_point(|(offset, _)| *offset <= matched)
        .checked_sub(1)
        .map_or(0, |index| origins[index].1)
        .min(text.len().saturating_sub(120));
    let start = floor_char_boundary(text, at);
    let end = ceil_char_boundary(text, (start + 160).min(text.len()));
    text[start..end].trim().chars().take(240).collect()
}

/// The nearest character boundary at or before `index`.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// The nearest character boundary at or after `index`.
fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// The target run of `orchestration.forceStopThread`: the active one, else the latest that ran.
fn force_stop_target(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Result<Option<Value>, SqliteError> {
    let sql = "SELECT run_id, status, ordinal, payload_json FROM orchestration_v2_projection_runs \
        WHERE thread_id = ?1 ORDER BY ordinal DESC, run_id DESC";
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([thread_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, i64, String)>>>()?;
    let run = |run_id: String, status: String, ordinal: i64, payload: String| {
        json!({
            "id": run_id,
            "status": status,
            "ordinal": ordinal,
            "payload": parse_json(&payload),
        })
    };
    for (run_id, status, ordinal, payload) in &rows {
        if matches!(
            status.as_str(),
            "preparing" | "starting" | "running" | "waiting"
        ) {
            return Ok(Some(run(
                run_id.clone(),
                status.clone(),
                *ordinal,
                payload.clone(),
            )));
        }
    }
    Ok(rows
        .iter()
        .find(|(_, status, _, _)| status != "queued")
        .map(|(run_id, status, ordinal, payload)| {
            run(run_id.clone(), status.clone(), *ordinal, payload.clone())
        }))
}

/// Decodes a `payload_json` column, treating anything else as an empty object.
fn parse_json(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
}

/// `orchestration.forceStopThread`: interrupts the thread's target run through the command sink.
async fn force_stop_thread(
    ctx: &ServerContext,
    payload: ForceStopThreadPayload,
) -> Result<Value, RpcFailure> {
    let thread_id = payload.thread_id.clone();
    let target = ctx
        .pool
        .read({
            let thread_id = thread_id.clone();
            move |conn| force_stop_target(conn, &thread_id)
        })
        .await
        .map_err(|error| force_stop_failure(&thread_id, &error))?;
    let Some(target) = target else {
        return Ok(json!({ "outcome": "released", "sharedWithThreadIds": [] }));
    };
    let run_id = target.get("id").and_then(Value::as_str).unwrap_or_default();
    if let Some(requested) = payload.run_id.as_deref() {
        // Force stop refuses once a newer run has started, so the run it names must be the target.
        if requested != run_id {
            return Err(RpcFailure::Fail(json!({
                "_tag": "OrchestrationV2ForceStopThreadError",
                "threadId": thread_id,
                "reason": "superseded",
                "message": "A new turn started, so nothing was force stopped.",
            })));
        }
    }
    // This server has no provider session manager to tear down, so a force stop can only end the
    // run: the interrupt commits through the same command sink `orchestration.dispatchCommand` uses.
    let command = json!({
        "type": "run.interrupt",
        "commandId": format!("server:force-stop:{run_id}:{}", crate::http::now_ms()),
        "threadId": thread_id,
        "runId": run_id,
        "reason": "force_stop",
    });
    let interrupted = crate::handlers::dispatch_command(ctx, &command)
        .await
        .is_ok();
    Ok(json!({
        "outcome": if interrupted { "killed" } else { "released" },
        "sharedWithThreadIds": [],
    }))
}

/// `OrchestrationV2ForceStopThreadError`.
fn force_stop_failure(thread_id: &str, error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2ForceStopThreadError",
        "threadId": thread_id,
        "message": "Failed to force stop the agent.",
        "cause": { "message": error.to_string() },
    }))
}

/// `orchestration.getNativeChildWork`: this server reads no provider child transcripts.
async fn get_native_child_work(
    ctx: &ServerContext,
    payload: ThreadIdPayload,
) -> Result<Value, RpcFailure> {
    let thread_id = payload.thread_id.clone();
    let exists = ctx
        .pool
        .read({
            let thread_id = thread_id.clone();
            move |conn| thread_exists(conn, &thread_id)
        })
        .await
        .map_err(|error| native_child_work_failure(&thread_id, &error))?;
    if !exists {
        return Err(native_child_work_failure(
            &thread_id,
            &projection_missing(&thread_id),
        ));
    }
    // No provider keeps a readable child transcript for this port, so the empty answer is the
    // only honest one.
    Ok(json!({ "children": [] }))
}

/// `OrchestrationV2GetNativeChildWorkError`.
fn native_child_work_failure(thread_id: &str, error: &SqliteError) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetNativeChildWorkError",
        "threadId": thread_id,
        "message": "Failed to read the subagent's work.",
        "cause": { "message": error.to_string() },
    }))
}

/// `orchestration.subscribeCommandOutput`: the item's recorded output once; a running command's
/// stream then stays open like the TS hub's, and a settled one ends.
fn subscribe_command_output(
    ctx: Arc<ServerContext>,
    payload: SubscribeCommandOutputPayload,
) -> impl futures_util::Stream<Item = Result<Value, RpcFailure>> {
    use futures_util::StreamExt as _;
    let SubscribeCommandOutputPayload { thread_id, item_id } = payload;
    let failure = thread_id.clone();
    futures_util::stream::once(async move {
        let Some(projection) = projection_or_none(&ctx, &thread_id)
            .await
            .map_err(|_| command_output_failure(&failure, "Failed to read command output."))?
        else {
            return Err(command_output_failure(&thread_id, "No such command."));
        };
        let item = projection
            .get("turnItems")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(item_id.as_str()))
            });
        let Some(item) = item else {
            return Err(command_output_failure(&thread_id, "No such command."));
        };
        if item.get("type").and_then(Value::as_str) != Some("command_execution") {
            return Err(command_output_failure(&thread_id, "No such command."));
        }
        let running = !matches!(
            item.get("status").and_then(Value::as_str),
            Some("completed" | "interrupted" | "failed" | "cancelled")
        );
        let frame = json!({
            "kind": "replace",
            "text": item.get("output").and_then(Value::as_str).unwrap_or_default(),
            "truncated": false,
            "running": running,
        });
        Ok((frame, running))
    })
    .flat_map(|result| {
        match result {
            // No live output hub feeds this server, so a running command gets no further frames.
            Ok((frame, true)) => futures_util::stream::once(std::future::ready(Ok(frame)))
                .chain(futures_util::stream::pending())
                .boxed(),
            Ok((frame, false)) => futures_util::stream::once(std::future::ready(Ok(frame))).boxed(),
            Err(failure) => futures_util::stream::once(std::future::ready(Err(failure))).boxed(),
        }
    })
}

/// `OrchestrationV2CommandOutputError`.
fn command_output_failure(thread_id: &str, message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2CommandOutputError",
        "threadId": thread_id,
        "message": message,
    }))
}

/// Registers this module's RPCs.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let family = Arc::clone(ctx);
    let worktree = Arc::clone(ctx);
    let metadata = Arc::clone(ctx);
    let older_settled = Arc::clone(ctx);
    let turn_item = Arc::clone(ctx);
    let find_thread = Arc::clone(ctx);
    let find_threads = Arc::clone(ctx);
    let native_child = Arc::clone(ctx);
    let force_stop = Arc::clone(ctx);
    let command_output = Arc::clone(ctx);
    router
        .typed_unary(
            "orchestration.getThreadFamily",
            move |_context, payload: ThreadIdPayload| {
                let ctx = Arc::clone(&family);
                async move { get_thread_family(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.getWorktreeThreadIds",
            move |_context, payload: WorktreePathPayload| {
                let ctx = Arc::clone(&worktree);
                async move { get_worktree_thread_ids(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.getThreadLinkMetadata",
            move |_context, payload: ThreadIdsPayload| {
                let ctx = Arc::clone(&metadata);
                async move { get_thread_link_metadata(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.getOlderSettledThreads",
            move |_context, payload: OlderSettledThreadsPayload| {
                let ctx = Arc::clone(&older_settled);
                async move { get_older_settled_threads(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.getTurnItem",
            move |_context, payload: TurnItemPayload| {
                let ctx = Arc::clone(&turn_item);
                async move { get_turn_item(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.searchThread",
            move |_context, payload: SearchThreadPayload| {
                let ctx = Arc::clone(&find_thread);
                async move { search_thread(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.searchThreads",
            move |_context, payload: SearchThreadsPayload| {
                let ctx = Arc::clone(&find_threads);
                async move { search_threads(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.getNativeChildWork",
            move |_context, payload: ThreadIdPayload| {
                let ctx = Arc::clone(&native_child);
                async move { get_native_child_work(&ctx, payload).await }
            },
        )
        .typed_unary(
            "orchestration.forceStopThread",
            move |_context, payload: ForceStopThreadPayload| {
                let ctx = Arc::clone(&force_stop);
                async move { force_stop_thread(&ctx, payload).await }
            },
        )
        .typed_stream(
            "orchestration.subscribeCommandOutput",
            move |_context, payload: SubscribeCommandOutputPayload| {
                subscribe_command_output(Arc::clone(&command_output), payload)
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{call, open_stream, test_context};
    use futures_util::StreamExt as _;
    use http_body_util::BodyExt as _;

    const AT: &str = "2026-01-01T00:00:00.000Z";

    /// A thread row plus its conversation, so the shell, projection and search readers all have
    /// something to read.
    async fn seed(ctx: &ServerContext, thread_id: &str, options: Seed) {
        let root = options.root.unwrap_or(thread_id).to_owned();
        let settled = options.settled.unwrap_or(AT);
        let payload = json!({
            "id": thread_id,
            "title": options.title,
            "createdAt": settled,
            "updatedAt": settled,
            "lineage": { "rootThreadId": root, "parentThreadId": options.parent },
            "worktreePath": options.worktree_path,
            "settledAt": settled,
            "settledOverride": "settled",
        });
        let runs = options.runs;
        ctx.pool
            .write({
                let thread_id = thread_id.to_owned();
                move |conn| {
                    conn.execute(
                        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, archived_at, payload_json) VALUES (?1, ?2, ?3, 'codex', 'full-access', 'default', ?4, ?4, NULL, ?5)",
                        rusqlite::params![
                            thread_id,
                            options.project_id,
                            options.title,
                            settled,
                            payload.to_string(),
                        ],
                    )?;
                    for (run_id, status) in runs {
                        conn.execute(
                            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, status, requested_at, payload_json) VALUES (?1, ?2, 1, 'codex', ?3, ?4, ?5)",
                            rusqlite::params![
                                format!("run-{run_id}-{thread_id}"),
                                thread_id,
                                status,
                                settled,
                                json!({ "id": format!("run-{run_id}-{thread_id}") }).to_string(),
                            ],
                        )?;
                    }
                    for (ordinal, item_type, item) in options.items {
                        let item = with_item_shape(&item, ordinal, item_type);
                        conn.execute(
                            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, ordinal, type, status, updated_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, 'completed', ?6, ?7)",
                            rusqlite::params![
                                format!("{thread_id}-item-{ordinal}"),
                                thread_id,
                                options.run_id,
                                ordinal,
                                item_type,
                                settled,
                                item.to_string(),
                            ],
                        )?;
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            let role = if item_type == "user_message" {
                                "user"
                            } else {
                                "assistant"
                            };
                            conn.execute(
                                "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, role, streaming, created_at, updated_at, payload_json) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5, ?6)",
                                rusqlite::params![
                                    format!("{thread_id}-message-{ordinal}"),
                                    thread_id,
                                    options.run_id,
                                    role,
                                    settled,
                                    json!({
                                        "text": text,
                                        "role": role,
                                        "id": format!("{thread_id}-message-{ordinal}"),
                                    })
                                    .to_string(),
                                ],
                            )?;
                        }
                    }
                    Ok(())
                }
            })
            .await
            .expect("the thread seeds");
    }

    /// The wire shape a stored turn item needs: its own id, type and ordinal, which the projection
    /// readers key off.
    fn with_item_shape(item: &Value, ordinal: i64, item_type: &str) -> Value {
        let mut shaped = item.as_object().cloned().unwrap_or_default();
        shaped.insert(
            "id".to_owned(),
            item.get("id")
                .cloned()
                .unwrap_or_else(|| json!("item-{ordinal}")),
        );
        shaped.insert("ordinal".to_owned(), json!(ordinal));
        shaped.insert("type".to_owned(), json!(item_type));
        shaped.insert("status".to_owned(), json!("completed"));
        Value::Object(shaped)
    }
    /// What a seeded thread looks like.
    struct Seed {
        project_id: &'static str,
        title: &'static str,
        root: Option<&'static str>,
        parent: Option<&'static str>,
        worktree_path: Option<&'static str>,
        settled: Option<&'static str>,
        run_id: &'static str,
        runs: Vec<(&'static str, &'static str)>,
        items: Vec<(i64, &'static str, Value)>,
    }

    impl Seed {
        fn new(thread_id: &'static str) -> Seed {
            Seed {
                project_id: "project-1",
                title: thread_id,
                root: None,
                parent: None,
                worktree_path: None,
                settled: None,
                run_id: "run-1",
                runs: Vec::new(),
                items: Vec::new(),
            }
        }
    }

    fn router_for(ctx: &Arc<ServerContext>) -> RpcRouter {
        crate::handlers::rpc_router(ctx)
    }

    fn thread_ids(value: &Value) -> Vec<String> {
        value
            .get("threads")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row.get("id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn get_thread_family_answers_the_shell_rows_of_the_family() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(&ctx, "thread-root", Seed::new("thread-root")).await;
        seed(
            &ctx,
            "thread-child",
            Seed {
                root: Some("thread-root"),
                ..Seed::new("thread-child")
            },
        )
        .await;
        seed(
            &ctx,
            "thread-outside",
            Seed {
                root: Some("other-root"),
                ..Seed::new("thread-outside")
            },
        )
        .await;
        let router = router_for(&ctx);
        let family = call(
            &router,
            "orchestration.getThreadFamily",
            json!({ "threadId": "thread-child" }),
        )
        .await
        .expect("the family answers");
        let ids = thread_ids(&family);
        assert!(
            ids.contains(&"thread-root".to_owned()),
            "case family {ids:?}"
        );
        assert!(
            ids.contains(&"thread-child".to_owned()),
            "case family {ids:?}"
        );
        assert!(
            !ids.contains(&"thread-outside".to_owned()),
            "case family {ids:?}"
        );
        assert!(
            family.get("snapshotSequence").is_some(),
            "case family {family}"
        );
    }

    #[tokio::test]
    async fn get_worktree_thread_ids_lists_the_threads_on_a_checkout() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-checkout",
            Seed {
                worktree_path: Some("/tmp/repo"),
                ..Seed::new("thread-checkout")
            },
        )
        .await;
        seed(
            &ctx,
            "thread-elsewhere",
            Seed {
                worktree_path: Some("/tmp/other"),
                ..Seed::new("thread-elsewhere")
            },
        )
        .await;
        let router = router_for(&ctx);
        let ids = call(
            &router,
            "orchestration.getWorktreeThreadIds",
            json!({ "worktreePath": "/tmp/repo/" }),
        )
        .await
        .expect("the checkout answers");
        assert_eq!(
            ids["threadIds"],
            json!(["thread-checkout"]),
            "case worktree {ids}"
        );
    }

    #[tokio::test]
    async fn get_thread_link_metadata_names_each_threads_title_and_project() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-titled",
            Seed {
                title: "Diff the ports",
                project_id: "project-9",
                ..Seed::new("thread-titled")
            },
        )
        .await;
        let router = router_for(&ctx);
        let metadata = call(
            &router,
            "orchestration.getThreadLinkMetadata",
            json!({ "threadIds": ["thread-titled", "thread-missing"] }),
        )
        .await
        .expect("metadata answers");
        assert_eq!(
            metadata["thread-titled"]["title"],
            json!("Diff the ports"),
            "case metadata {metadata}"
        );
        assert_eq!(
            metadata["thread-titled"]["projectId"],
            json!("project-9"),
            "case metadata {metadata}"
        );
        assert!(metadata.get("thread-missing").is_none(), "case {metadata}");
    }

    #[tokio::test]
    async fn get_older_settled_threads_pages_below_the_cursor_and_counts_a_zero_page() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        for (thread_id, settled) in [
            ("thread-a", "2026-01-01T00:00:00.000Z"),
            ("thread-b", "2026-01-02T00:00:00.000Z"),
            ("thread-c", "2026-01-03T00:00:00.000Z"),
        ] {
            seed(
                &ctx,
                thread_id,
                Seed {
                    settled: Some(settled),
                    ..Seed::new(thread_id)
                },
            )
            .await;
        }
        let router = router_for(&ctx);
        let page = call(
            &router,
            "orchestration.getOlderSettledThreads",
            json!({
                "before": { "settledAt": "2026-01-04T00:00:00.000Z" },
                "limit": 2,
            }),
        )
        .await
        .expect("a page answers");
        assert_eq!(
            thread_ids(&page),
            vec!["thread-c".to_owned(), "thread-b".to_owned()],
            "case page {page}"
        );
        let counted = call(
            &router,
            "orchestration.getOlderSettledThreads",
            json!({
                "before": { "settledAt": "2026-01-04T00:00:00.000Z" },
                "limit": 0,
            }),
        )
        .await
        .expect("a count answers");
        assert_eq!(
            counted["counts"],
            json!([{ "projectId": "project-1", "count": 3 }]),
            "case counts {counted}"
        );
        let next = call(
            &router,
            "orchestration.getOlderSettledThreads",
            json!({
                "before": { "settledAt": "2026-01-02T00:00:00.000Z", "threadId": "thread-b" },
                "limit": 5,
            }),
        )
        .await
        .expect("the next page answers");
        assert_eq!(
            thread_ids(&next),
            vec!["thread-a".to_owned()],
            "case next {next}"
        );
    }

    #[tokio::test]
    async fn get_turn_item_answers_the_item_and_null_for_a_missing_one() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-items",
            Seed {
                items: vec![(
                    0,
                    "user_message",
                    json!({ "id": "item-0", "text": "hello" }),
                )],
                ..Seed::new("thread-items")
            },
        )
        .await;
        let router = router_for(&ctx);
        let found = call(
            &router,
            "orchestration.getTurnItem",
            json!({ "threadId": "thread-items", "itemId": "item-0" }),
        )
        .await
        .expect("the item answers");
        assert_eq!(found["item"]["id"], json!("item-0"), "case item {found}");
        let missing = call(
            &router,
            "orchestration.getTurnItem",
            json!({ "threadId": "thread-items", "itemId": "item-9" }),
        )
        .await
        .expect("the missing item answers");
        assert_eq!(missing["item"], Value::Null, "case item {missing}");
        let unknown = call(
            &router,
            "orchestration.getTurnItem",
            json!({ "threadId": "thread-unknown", "itemId": "item-0" }),
        )
        .await;
        assert!(unknown.is_err(), "an unknown thread fails, got {unknown:?}");
    }

    #[tokio::test]
    async fn search_thread_counts_matches_and_names_the_navigated_entry() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-search",
            Seed {
                items: vec![
                    (
                        0,
                        "user_message",
                        json!({ "id": "item-0", "text": "fix the ports", "runId": "run-1" }),
                    ),
                    (
                        1,
                        "assistant_message",
                        json!({ "id": "item-1", "text": "the ports are fixed", "runId": "run-1" }),
                    ),
                    (
                        2,
                        "thought",
                        json!({ "id": "item-2", "text": "nothing here" }),
                    ),
                ],
                ..Seed::new("thread-search")
            },
        )
        .await;
        let router = router_for(&ctx);
        let found = call(
            &router,
            "orchestration.searchThread",
            json!({ "threadId": "thread-search", "query": "ports" }),
        )
        .await
        .expect("the search answers");
        assert_eq!(found["totalMatches"], json!(2), "case search {found}");
        assert_eq!(found["activeIndex"], json!(0), "case search {found}");
        assert_eq!(
            found["match"]["entryId"],
            json!("item-0"),
            "case search {found}"
        );
        assert_eq!(
            found["navigation"].as_array().map(Vec::len),
            Some(2),
            "case search {found}"
        );
        let last = call(
            &router,
            "orchestration.searchThread",
            json!({ "threadId": "thread-search", "query": "ports", "index": 1 }),
        )
        .await
        .expect("the indexed search answers");
        assert_eq!(
            last["match"]["entryId"],
            json!("item-1"),
            "case search {last}"
        );
        assert!(
            call(
                &router,
                "orchestration.searchThread",
                json!({ "threadId": "thread-unknown", "query": "ports" }),
            )
            .await
            .is_err(),
            "an unknown thread fails"
        );
    }

    #[tokio::test]
    async fn search_threads_ranks_newest_message_matches_first() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-old",
            Seed {
                settled: Some("2026-01-01T00:00:00.000Z"),
                items: vec![(
                    0,
                    "user_message",
                    json!({ "id": "item-0", "text": "wire the ports" }),
                )],
                ..Seed::new("thread-old")
            },
        )
        .await;
        seed(
            &ctx,
            "thread-new",
            Seed {
                settled: Some("2026-01-05T00:00:00.000Z"),
                items: vec![(
                    0,
                    "assistant_message",
                    json!({ "id": "item-0", "text": "the ports answer" }),
                )],
                ..Seed::new("thread-new")
            },
        )
        .await;
        let router = router_for(&ctx);
        let matches = call(
            &router,
            "orchestration.searchThreads",
            json!({ "query": "ports", "limit": 5 }),
        )
        .await
        .expect("the search answers");
        let rows = matches["matches"].as_array().expect("matches").clone();
        assert_eq!(
            rows.iter()
                .map(|row| row["threadId"].as_str().expect("a thread id"))
                .collect::<Vec<_>>(),
            vec!["thread-new", "thread-old"],
            "case matches {matches}"
        );
        assert_eq!(rows[1]["source"], json!("user"), "case matches {matches}");
        assert_eq!(
            rows[0]["source"],
            json!("assistant"),
            "case matches {matches}"
        );
        assert!(
            call(
                &router,
                "orchestration.searchThreads",
                json!({ "query": "x" })
            )
            .await
            .is_err(),
            "a one-character query fails"
        );
    }

    #[tokio::test]
    async fn get_native_child_work_answers_no_children() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(&ctx, "thread-native", Seed::new("thread-native")).await;
        let router = router_for(&ctx);
        let children = call(
            &router,
            "orchestration.getNativeChildWork",
            json!({ "threadId": "thread-native" }),
        )
        .await
        .expect("the answer arrives");
        assert_eq!(
            children,
            json!({ "children": [] }),
            "case native {children}"
        );
        assert!(
            call(
                &router,
                "orchestration.getNativeChildWork",
                json!({ "threadId": "thread-unknown" }),
            )
            .await
            .is_err(),
            "an unknown thread fails"
        );
    }

    #[tokio::test]
    async fn force_stop_thread_releases_a_thread_with_no_run_and_refuses_a_superseded_one() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-stop",
            Seed {
                items: vec![(
                    0,
                    "user_message",
                    json!({ "id": "item-0", "text": "stop me" }),
                )],
                ..Seed::new("thread-stop")
            },
        )
        .await;
        seed(
            &ctx,
            "thread-running",
            Seed {
                run_id: "run-live",
                runs: vec![("live", "running")],
                items: vec![(0, "user_message", json!({ "id": "item-0", "text": "hold" }))],
                ..Seed::new("thread-running")
            },
        )
        .await;
        let router = router_for(&ctx);
        let released = call(
            &router,
            "orchestration.forceStopThread",
            json!({ "threadId": "thread-stop" }),
        )
        .await
        .expect("the stop answers");
        assert!(
            matches!(
                released["outcome"].as_str(),
                Some("killed" | "released" | "releasing" | "shared")
            ),
            "case stop {released}"
        );
        assert_eq!(
            released["sharedWithThreadIds"],
            json!([]),
            "case stop {released}"
        );
        let superseded = call(
            &router,
            "orchestration.forceStopThread",
            json!({ "threadId": "thread-running", "runId": "run-older" }),
        )
        .await;
        assert!(
            superseded.is_err(),
            "a superseded run refuses the stop, got {superseded:?}"
        );
    }

    #[tokio::test]
    async fn subscribe_command_output_replaces_the_recorded_output_once() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(
            &ctx,
            "thread-command",
            Seed {
                items: vec![(
                    0,
                    "command_execution",
                    json!({ "id": "command-0", "output": "all tests passed" }),
                )],
                ..Seed::new("thread-command")
            },
        )
        .await;
        let router = router_for(&ctx);
        let mut stream = open_stream(
            &router,
            "orchestration.subscribeCommandOutput",
            json!({ "threadId": "thread-command", "itemId": "command-0" }),
        );
        let frame = stream.next().await.expect("a frame").expect("a frame");
        assert_eq!(frame["kind"], json!("replace"), "case frame {frame}");
        assert_eq!(
            frame["text"],
            json!("all tests passed"),
            "case frame {frame}"
        );
        assert_eq!(frame["running"], json!(false), "case frame {frame}");
        assert!(
            stream.next().await.is_none(),
            "the stream ends after one frame"
        );
        let mut missing = open_stream(
            &router,
            "orchestration.subscribeCommandOutput",
            json!({ "threadId": "thread-command", "itemId": "command-9" }),
        );
        assert!(
            missing.next().await.is_some_and(|frame| frame.is_err()),
            "an unknown command fails"
        );
    }

    fn orch_rpc() -> t3_rpc::ws::RpcState {
        t3_rpc::ws::RpcState {
            auth: Arc::new(
                t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig::default())
                    .expect("auth store"),
            ),
            router: Arc::new(RpcRouter::new()),
        }
    }

    async fn get(ctx: Arc<ServerContext>, path: &str) -> (axum::http::StatusCode, Value) {
        let router = routes(ctx, orch_rpc());
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri(path)
                .body(axum::body::Body::empty())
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
        let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn the_shell_route_answers_401_without_a_credential() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let (status, body) = get(Arc::clone(&ctx), ORCHESTRATION_SHELL_ROUTE).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "case {body}");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case {body}"
        );
    }

    #[tokio::test]
    async fn the_thread_route_answers_401_without_a_credential() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let path = ORCHESTRATION_THREAD_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get(Arc::clone(&ctx), &path).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "case {body}");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case {body}"
        );
    }

    #[tokio::test]
    async fn the_bounded_route_answers_401_without_a_credential() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let path = ORCHESTRATION_THREAD_BOUNDED_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get(Arc::clone(&ctx), &path).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "case {body}");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case {body}"
        );
    }

    #[tokio::test]
    async fn the_history_route_answers_401_without_a_credential() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let path =
            ORCHESTRATION_THREAD_HISTORY_ROUTE.replace("{threadId}", "thread-http") + "?cursor=c-1";
        let (status, body) = get(Arc::clone(&ctx), &path).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "case {body}");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case {body}"
        );
    }

    #[tokio::test]
    async fn the_transcript_route_answers_401_without_a_credential() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let path = ORCHESTRATION_THREAD_TRANSCRIPT_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get(Arc::clone(&ctx), &path).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "case {body}");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentAuthInvalidError"),
            "case {body}"
        );
    }

    /// An RPC state whose session holds no scope, and that session's token.
    fn unscoped_rpc() -> (t3_rpc::ws::RpcState, String) {
        let auth = Arc::new(
            t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig {
                desktop_bootstrap_token: Some("bootstrap".to_owned()),
                ..t3_rpc::auth::AuthConfig::default()
            })
            .expect("auth store"),
        );
        let issued = auth
            .issue_session("unscoped-test", &[], 3_600_000, None, crate::http::now_ms())
            .expect("the session");
        (
            t3_rpc::ws::RpcState {
                auth,
                router: Arc::new(RpcRouter::new()),
            },
            issued.access_token,
        )
    }

    /// An RPC state whose sessions hold the given scopes, and the token of one such session.
    fn scoped_rpc(scopes: &[AuthEnvironmentScope]) -> (t3_rpc::ws::RpcState, String) {
        let auth = Arc::new(
            t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig {
                desktop_bootstrap_token: Some("bootstrap".to_owned()),
                ..t3_rpc::auth::AuthConfig::default()
            })
            .expect("auth store"),
        );
        let issued = auth
            .exchange_bootstrap_token("bootstrap", Some(scopes), crate::http::now_ms())
            .expect("the exchange");
        (
            t3_rpc::ws::RpcState {
                auth,
                router: Arc::new(RpcRouter::new()),
            },
            issued.access_token,
        )
    }

    async fn get_with(
        ctx: Arc<ServerContext>,
        rpc: &t3_rpc::ws::RpcState,
        token: &str,
        path: &str,
    ) -> (axum::http::StatusCode, Value) {
        let router = routes(ctx, rpc.clone());
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri(path)
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-t3-orchestration-protocol", "2")
                .body(axum::body::Body::empty())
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
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn the_thread_routes_answer_the_projection_of_a_known_thread_and_404_an_unknown_one() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(&ctx, "thread-http", Seed::new("thread-http")).await;
        let (rpc, token) = scoped_rpc(&[AuthEnvironmentScope::OrchestrationRead]);
        let path = ORCHESTRATION_THREAD_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get_with(Arc::clone(&ctx), &rpc, &token, &path).await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "case {path} body {body}"
        );
        assert_eq!(
            body["projection"]["thread"]["id"],
            json!("thread-http"),
            "case {body}"
        );
        assert!(body.get("snapshotSequence").is_some(), "case {body}");
        let transcript = ORCHESTRATION_THREAD_TRANSCRIPT_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get_with(Arc::clone(&ctx), &rpc, &token, &transcript).await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "case {transcript} body {body}"
        );
        assert_eq!(body["threadId"], json!("thread-http"), "case {body}");
        let bounded = ORCHESTRATION_THREAD_BOUNDED_ROUTE.replace("{threadId}", "thread-http");
        let (status, body) = get_with(Arc::clone(&ctx), &rpc, &token, &bounded).await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "case {bounded} body {body}"
        );
        assert_eq!(body["hasMoreHistory"], json!(false), "case {body}");
        let history = ORCHESTRATION_THREAD_HISTORY_ROUTE.replace("{threadId}", "thread-http")
            + "?cursor="
            + &history_cursor();
        let (status, body) = get_with(Arc::clone(&ctx), &rpc, &token, &history).await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "case {history} body {body}"
        );
        assert_eq!(body["items"], json!([]), "case {body}");
        let missing = ORCHESTRATION_THREAD_ROUTE.replace("{threadId}", "thread-unknown");
        let (status, body) = get_with(Arc::clone(&ctx), &rpc, &token, &missing).await;
        assert_eq!(
            status,
            axum::http::StatusCode::NOT_FOUND,
            "case {missing} body {body}"
        );
        assert_eq!(
            body["_tag"],
            json!("EnvironmentResourceNotFoundError"),
            "case {body}"
        );
        assert_eq!(body["reason"], json!("thread_not_found"), "case {body}");
    }

    #[tokio::test]
    async fn the_shell_route_answers_the_snapshot_to_a_session_with_the_scope() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(&ctx, "thread-http", Seed::new("thread-http")).await;
        let (rpc, token) = scoped_rpc(&[AuthEnvironmentScope::OrchestrationRead]);
        let (status, body) =
            get_with(Arc::clone(&ctx), &rpc, &token, ORCHESTRATION_SHELL_ROUTE).await;
        assert_eq!(status, axum::http::StatusCode::OK, "case {body}");
        assert!(body.get("threads").is_some(), "case {body}");
        assert!(
            body.get("projectIdentities").is_some(),
            "case the identity digest, got {body}"
        );
        // The bootstrap token holds every scope, so an unscoped session is issued directly.
        let (missing_scope, unscoped) = unscoped_rpc();
        let (status, body) = get_with(
            Arc::clone(&ctx),
            &missing_scope,
            &unscoped,
            ORCHESTRATION_SHELL_ROUTE,
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "case a session without the scope, got {body}"
        );
        assert_eq!(
            body["_tag"],
            json!("EnvironmentScopeRequiredError"),
            "case {body}"
        );
    }

    #[tokio::test]
    async fn a_request_with_a_credential_of_the_wrong_kind_is_refused_too() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        let router = routes(ctx, orch_rpc());
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri(ORCHESTRATION_SHELL_ROUTE)
                .header(axum::http::header::AUTHORIZATION, "Bearer not-a-session")
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNAUTHORIZED,
            "a made-up credential is refused"
        );
    }

    /// A cursor in the TS `encodeThreadHistoryCursor` shape.
    fn history_cursor() -> String {
        URL_SAFE_NO_PAD.encode(
            json!({ "v": 1, "seq": 3, "st": "thread-http", "si": "item-1", "p": 0 }).to_string(),
        )
    }

    #[test]
    fn a_history_cursor_must_have_the_ts_shape() {
        assert!(is_valid_thread_history_cursor(&history_cursor()));
        let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
        for (case, cursor) in [
            ("empty", String::new()),
            ("not base64", "%%%".to_owned()),
            ("not json", URL_SAFE_NO_PAD.encode("c-1")),
            (
                "wrong version",
                encode(json!({ "v": 2, "seq": 1, "st": "t", "si": "i", "p": 0 })),
            ),
            (
                "negative seq",
                encode(json!({ "v": 1, "seq": -1, "st": "t", "si": "i", "p": 0 })),
            ),
            (
                "empty source",
                encode(json!({ "v": 1, "seq": 1, "st": "", "si": "i", "p": 0 })),
            ),
            (
                "bad inclusive",
                encode(json!({ "v": 1, "seq": 1, "st": "t", "si": "i", "p": 0, "inclusive": 1 })),
            ),
            ("too long", "a".repeat(THREAD_HISTORY_CURSOR_MAX_LENGTH + 1)),
        ] {
            assert!(!is_valid_thread_history_cursor(&cursor), "case {case}");
        }
    }

    #[test]
    fn a_search_with_no_matches_or_a_huge_offset_answers_a_non_negative_index() {
        let payload = |index: Option<i64>, offset: Option<i64>| SearchThreadPayload {
            thread_id: "thread".to_owned(),
            query: "q".to_owned(),
            index,
            offset,
            start: None,
        };
        assert_eq!(search_active_index(&[], &payload(None, None), 0), 0);
        assert_eq!(search_active_index(&[], &payload(Some(5), None), 0), 0);
        let documents = [FindDocument {
            entry_id: "entry".to_owned(),
            run_id: Value::Null,
            count: 3,
        }];
        let wrapped = search_active_index(&documents, &payload(None, Some(i64::MAX)), 3);
        assert_eq!(wrapped, i64::MAX.rem_euclid(3));
        let wrapped = search_active_index(&documents, &payload(None, Some(i64::MIN)), 3);
        assert_eq!(wrapped, i64::MIN.rem_euclid(3));
        assert_eq!(
            search_active_index(&documents, &payload(Some(9), None), 3),
            2
        );
    }

    #[test]
    fn a_snippet_survives_case_folding_that_changes_byte_lengths() {
        let text = format!("{}needle and more", "\u{130}".repeat(200));
        let found = snippet(&text, "needle");
        assert!(found.contains("needle"), "case {found}");
        for text in ["\u{130}\u{130}x", "x\u{130}", "\u{130}"] {
            let _ = snippet(text, "x");
            let _ = snippet(text, "zz");
        }
    }

    #[tokio::test]
    async fn the_routes_require_the_orchestration_protocol_header() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(home.path());
        seed(&ctx, "thread-http", Seed::new("thread-http")).await;
        let (rpc, token) = scoped_rpc(&[AuthEnvironmentScope::OrchestrationRead]);
        for (case, protocol) in [("missing", None), ("wrong", Some("1"))] {
            let mut request = axum::http::Request::builder()
                .uri(ORCHESTRATION_SHELL_ROUTE)
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"));
            if let Some(protocol) = protocol {
                request = request.header("x-t3-orchestration-protocol", protocol);
            }
            let response = tower::ServiceExt::oneshot(
                routes(Arc::clone(&ctx), rpc.clone()),
                request.body(axum::body::Body::empty()).expect("request"),
            )
            .await
            .expect("response");
            assert_eq!(
                response.status(),
                axum::http::StatusCode::BAD_REQUEST,
                "case {case}"
            );
            assert_eq!(
                response
                    .headers()
                    .get("cache-control")
                    .map(axum::http::HeaderValue::as_bytes),
                Some(&b"no-store"[..]),
                "case {case}"
            );
        }
    }
}
