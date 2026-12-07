//! Single-thread reads: the `OrchestrationV2ThreadProjection` a command or RPC reads (lane F2-07).
//!
//! `ProjectionStore.readCanonicalProjection()` with no window and no filter reads every
//! collection of one thread and returns them in the wire's key order. Every collection is a
//! `payload_json` column, so the reads are the same SELECTs with the same `ORDER BY` clauses, and
//! the payloads travel as they are stored.

use std::collections::{HashMap, HashSet};

#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};

use crate::error::SqliteError;

/// `OrchestrationV2ThreadProjection`'s keys, in schema order.
pub const PROJECTION_KEYS: &[&str] = &[
    "thread",
    "runs",
    "attempts",
    "nodes",
    "subagents",
    "providerSessions",
    "providerThreads",
    "providerTurns",
    "runtimeRequests",
    "messages",
    "plans",
    "turnItems",
    "checkpointScopes",
    "checkpoints",
    "contextHandoffs",
    "contextTransfers",
    "visibleTurnItems",
    "updatedAt",
];

/// One `payload_json` column of a projection table.
const TURN_ITEMS: &str = "orchestration_v2_projection_turn_items";

/// The provider-thread SELECT: every rowid the thread owns, its nodes own, or its subagents name,
/// resolved through indexes so the table itself is never scanned.
const PROVIDER_THREADS_SQL: &str = "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
     WHERE rowid IN ( \
       SELECT rowid FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1 \
       UNION \
       SELECT rowid FROM orchestration_v2_projection_provider_threads \
         INDEXED BY orchestration_v2_projection_provider_threads_owner_idx \
         WHERE owner_node_id IN ( \
           SELECT owner.node_id \
           FROM orchestration_v2_projection_provider_threads AS owned \
             INDEXED BY orchestration_v2_projection_provider_threads_owner_idx \
           CROSS JOIN orchestration_v2_projection_nodes AS owner \
             ON owner.node_id = owned.owner_node_id \
           WHERE owned.owner_node_id IS NOT NULL AND owner.thread_id = ?1 \
         ) \
       UNION \
       SELECT rowid FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id IN ( \
           SELECT provider_thread_id FROM orchestration_v2_projection_subagents \
           WHERE thread_id = ?1 AND provider_thread_id IS NOT NULL \
         ) \
     ) \
     ORDER BY COALESCE(first_run_ordinal, 0), provider_thread_id ASC";

/// `ProjectionStore.getForkSourceRunIds`: the fork's stored run ids, or every source run at or
/// before the fork run that was not rolled back before the fork was made.
const FORK_SOURCE_RUN_IDS_SQL: &str = "SELECT COALESCE(fork.fork_run_ids_json, ( \
     SELECT json_group_array(run.run_id) \
     FROM orchestration_v2_projection_runs AS run \
     WHERE run.thread_id = json_extract(fork.payload_json, '$.forkedFrom.threadId') \
       AND run.ordinal <= ( \
         SELECT ordinal FROM orchestration_v2_projection_runs \
         WHERE run_id = json_extract(fork.payload_json, '$.forkedFrom.runId') \
       ) \
       AND NOT COALESCE( \
         run.status = 'rolled_back' AND julianday(run.completed_at) < julianday(fork.created_at), 0 \
       ) \
     )) AS run_ids \
     FROM orchestration_v2_projection_threads AS fork WHERE fork.thread_id = ?1";

/// `PayloadRow[]` for one thread, each row decoded to its JSON value.
fn payloads(
    conn: &rusqlite::Connection,
    sql: &str,
    thread_id: &str,
    column: &str,
) -> Result<Vec<Value>, SqliteError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    rows.iter()
        .map(|text| {
            serde_json::from_str(text).map_err(|source| SqliteError::InvalidJson {
                column: column.to_owned(),
                source,
            })
        })
        .collect()
}

/// What a read does when a run fork's source thread has no projection row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingForkSource {
    /// `ProjectionStore.getThreadProjection`: the read fails, naming the missing source.
    Fail,
    /// `ProjectionStore.getThreadRecords`, which the reducer plans against: no fork history is
    /// read, so the thread keeps its local rows.
    LocalOnly,
}

/// Reads the `OrchestrationV2ThreadProjection` of one thread, or `None` when it has no projection.
///
/// # Errors
/// A failed statement, a `payload_json` column that does not hold JSON, or (with
/// [`MissingForkSource::Fail`]) a run fork whose source thread has no projection.
pub fn load_thread_projection(
    conn: &rusqlite::Connection,
    thread_id: &str,
    missing_source: MissingForkSource,
) -> Result<Option<Map<String, Value>>, SqliteError> {
    // Every SELECT must see one snapshot, like `ProjectionStore`'s `sql.withTransaction`.
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let result = read_thread_projection(conn, thread_id, &HashSet::new(), missing_source);
    match result {
        Ok(projection) => {
            if let Some(transaction) = transaction {
                transaction.commit()?;
            }
            Ok(projection)
        }
        Err(error) => Err(error),
    }
}

/// The reads of `load_thread_projection`, without the read transaction around them.
// reason: one TS read, one block per collection, in the wire's key order.
#[allow(clippy::too_many_lines)]
fn read_thread_projection(
    conn: &rusqlite::Connection,
    thread_id: &str,
    seen: &HashSet<String>,
    missing_source: MissingForkSource,
) -> Result<Option<Map<String, Value>>, SqliteError> {
    let thread: Option<Value> = match conn.query_row(
        "SELECT payload_json FROM orchestration_v2_projection_threads \
         WHERE thread_id = ?1 LIMIT 1",
        [thread_id],
        |row| row.get::<_, String>(0),
    ) {
        Ok(text) => Some(decode_payload(
            "orchestration_v2_projection_threads",
            &text,
        )?),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(error) => return Err(SqliteError::Sqlite(error)),
    };
    let Some(thread) = thread else {
        return Ok(None);
    };

    let runs = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 ORDER BY ordinal ASC",
        thread_id,
        "orchestration_v2_projection_runs",
    )?;
    let attempts = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
         WHERE thread_id = ?1 ORDER BY run_id ASC, attempt_ordinal ASC",
        thread_id,
        "orchestration_v2_projection_run_attempts",
    )?;
    let nodes = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_nodes AS node \
         WHERE node.thread_id = ?1 ORDER BY COALESCE(node.started_at, ''), node.node_id ASC",
        thread_id,
        "orchestration_v2_projection_nodes",
    )?;
    let subagents = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_subagents AS subagent \
         WHERE subagent.thread_id = ?1 ORDER BY COALESCE(started_at, ''), subagent_id ASC",
        thread_id,
        "orchestration_v2_projection_subagents",
    )?;
    let provider_sessions = payloads(
        conn,
        "SELECT sessions.payload_json \
         FROM orchestration_v2_projection_provider_sessions AS sessions \
         INNER JOIN orchestration_v2_projection_provider_session_bindings AS bindings \
           ON bindings.provider_session_id = sessions.provider_session_id \
         WHERE bindings.thread_id = ?1 \
         ORDER BY sessions.updated_at ASC, sessions.provider_session_id ASC",
        thread_id,
        "orchestration_v2_projection_provider_sessions",
    )?;
    // A thread reads the provider threads it owns, the ones its nodes own, and its subagents'.
    let provider_threads = payloads(
        conn,
        PROVIDER_THREADS_SQL,
        thread_id,
        "orchestration_v2_projection_provider_threads",
    )?;
    let provider_turns = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 ORDER BY provider_thread_id ASC, ordinal ASC",
        thread_id,
        "orchestration_v2_projection_provider_turns",
    )?;
    let runtime_requests = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
         WHERE thread_id = ?1 ORDER BY created_at ASC, runtime_request_id ASC",
        thread_id,
        "orchestration_v2_projection_runtime_requests",
    )?;
    let plans = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_plans \
         WHERE thread_id = ?1 ORDER BY plan_id ASC",
        thread_id,
        "orchestration_v2_projection_plans",
    )?;
    let turn_items = payloads(
        conn,
        &format!(
            "SELECT payload_json FROM {TURN_ITEMS} \
             WHERE thread_id = ?1 ORDER BY ordinal ASC, turn_item_id ASC"
        ),
        thread_id,
        TURN_ITEMS,
    )?;
    let mut messages = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 ORDER BY created_at ASC, message_id ASC",
        thread_id,
        "orchestration_v2_projection_messages",
    )?;
    let checkpoint_scopes = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
         WHERE thread_id = ?1 ORDER BY ordinal_within_parent ASC, scope_id ASC",
        thread_id,
        "orchestration_v2_projection_checkpoint_scopes",
    )?;
    let checkpoints = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 ORDER BY scope_id ASC, ordinal_within_scope ASC",
        thread_id,
        "orchestration_v2_projection_checkpoints",
    )?;
    let context_handoffs = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
         WHERE thread_id = ?1 ORDER BY rowid ASC",
        thread_id,
        "orchestration_v2_projection_context_handoffs",
    )?;
    let context_transfers = payloads(
        conn,
        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
         WHERE source_thread_id = ?1 OR target_thread_id = ?1 ORDER BY rowid ASC",
        thread_id,
        "orchestration_v2_projection_context_transfers",
    )?;

    // A message's turn item fixes its place in the conversation.
    let ordinals = message_ordinals(&turn_items);
    messages.sort_by(|left, right| compare_messages(left, right, &ordinals));
    let visible_turn_items = build_visible_turn_items(
        conn,
        thread_id,
        &thread,
        &runs,
        &attempts,
        &turn_items,
        seen,
        missing_source,
    )?;

    let collections: [(&str, Vec<Value>); 15] = [
        ("runs", runs),
        ("attempts", attempts),
        ("nodes", nodes),
        ("subagents", subagents),
        ("providerSessions", provider_sessions),
        ("providerThreads", provider_threads),
        ("providerTurns", provider_turns),
        ("runtimeRequests", runtime_requests),
        ("messages", messages),
        ("plans", plans),
        ("turnItems", turn_items),
        ("checkpointScopes", checkpoint_scopes),
        ("checkpoints", checkpoints),
        ("contextHandoffs", context_handoffs),
        ("contextTransfers", context_transfers),
    ];
    let mut values: HashMap<&str, Value> = HashMap::new();
    for (key, rows) in collections {
        values.insert(key, Value::Array(rows));
    }
    values.insert("thread", thread.clone());
    values.insert("visibleTurnItems", Value::Array(visible_turn_items));
    values.insert(
        "updatedAt",
        thread.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    let mut projection = Map::with_capacity(PROJECTION_KEYS.len());
    for key in PROJECTION_KEYS {
        if let Some(value) = values.get(*key) {
            projection.insert((*key).to_owned(), value.clone());
        }
    }
    Ok(Some(projection))
}

/// Decodes one `payload_json` column.
fn decode_payload(column: &str, text: &str) -> Result<Value, SqliteError> {
    serde_json::from_str(text).map_err(|source| SqliteError::InvalidJson {
        column: column.to_owned(),
        source,
    })
}

/// The lowest turn-item ordinal of every message a user or assistant item names.
fn message_ordinals(turn_items: &[Value]) -> HashMap<String, i64> {
    let mut ordinals: HashMap<String, i64> = HashMap::new();
    for item in turn_items {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        if kind != "user_message" && kind != "assistant_message" {
            continue;
        }
        let Some(message_id) = item.get("messageId").and_then(Value::as_str) else {
            continue;
        };
        let Some(ordinal) = item.get("ordinal").and_then(Value::as_i64) else {
            continue;
        };
        ordinals
            .entry(message_id.to_owned())
            .and_modify(|known| *known = (*known).min(ordinal))
            .or_insert(ordinal);
    }
    ordinals
}

/// `sortMessagesByTurnItemOrder`: turn-item ordinal first, then `createdAt`, then the id.
///
/// The rows already arrive ordered by `created_at, message_id`, and every `createdAt` is one
/// fixed-width `DateTimeUtc` instant, so comparing those strings is the same order the epoch
/// millis comparison produces.
fn compare_messages<'a>(
    left: &'a Value,
    right: &'a Value,
    ordinals: &HashMap<String, i64>,
) -> std::cmp::Ordering {
    let ordinal_of = |message: &Value| -> i64 {
        message
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| ordinals.get(id))
            .copied()
            .unwrap_or(i64::MAX)
    };
    let created_at = |message: &'a Value| -> &'a str {
        message
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let id_of = |message: &'a Value| -> &'a str {
        message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    ordinal_of(left)
        .cmp(&ordinal_of(right))
        .then_with(|| created_at(left).cmp(created_at(right)))
        .then_with(|| id_of(left).cmp(id_of(right)))
}

/// `ProjectionStore.activeLocalTurnItems`'s filter: the items a rolled-back, queued or superseded
/// run leaves out of the transcript, in their stored order.
fn visible_items<'a>(
    runs: &[Value],
    attempts: &[Value],
    turn_items: &'a [Value],
) -> Vec<&'a Value> {
    // A run's last state wins: a rolled-back or held run hides its items, any other run shows them.
    let mut statuses: HashMap<&str, &str> = HashMap::new();
    for run in runs {
        let Some(id) = run.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(status) = run.get("status").and_then(Value::as_str) else {
            continue;
        };
        if status == "rolled_back" || is_held_run(run) {
            statuses.insert(id, status);
        } else {
            statuses.remove(id);
        }
    }
    // A superseded attempt hides the interrupt results its roots produced.
    let mut superseded_roots: HashMap<&str, HashSet<&str>> = HashMap::new();
    for attempt in attempts {
        if attempt.get("status").and_then(Value::as_str) != Some("superseded") {
            continue;
        }
        let Some(run_id) = attempt.get("runId").and_then(Value::as_str) else {
            continue;
        };
        let Some(root_node_id) = attempt.get("rootNodeId").and_then(Value::as_str) else {
            continue;
        };
        superseded_roots
            .entry(run_id)
            .or_default()
            .insert(root_node_id);
    }
    if statuses.is_empty() && superseded_roots.is_empty() {
        return turn_items.iter().collect();
    }
    let mut interrupt_runs: HashSet<&str> = HashSet::new();
    if !superseded_roots.is_empty() {
        for item in turn_items {
            if item.get("type").and_then(Value::as_str) == Some("run_interrupt_request")
                && item.get("status").and_then(Value::as_str) != Some("cancelled")
                && let Some(run_id) = item.get("runId").and_then(Value::as_str)
            {
                interrupt_runs.insert(run_id);
            }
        }
    }
    let mut out = Vec::new();
    for item in turn_items {
        if is_visible_item(item, &statuses, &superseded_roots, &interrupt_runs) {
            out.push(item);
        }
    }
    out
}

/// `isHeldRun`: a run that has not started yet, or one that was cancelled before it could.
fn is_held_run(run: &Value) -> bool {
    let Some(status) = run.get("status").and_then(Value::as_str) else {
        return false;
    };
    status == "queued"
        || (status == "cancelled" && run.get("startedAt").is_some_and(Value::is_null))
}

/// One item's place in the visibility filter.
fn is_visible_item(
    item: &Value,
    statuses: &HashMap<&str, &str>,
    superseded_roots: &HashMap<&str, HashSet<&str>>,
    interrupt_runs: &HashSet<&str>,
) -> bool {
    let run_id = item.get("runId").and_then(Value::as_str);
    let status = run_id.and_then(|run_id| statuses.get(run_id).copied());
    if status == Some("rolled_back") {
        return false;
    }
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    if matches!(status, Some("queued" | "cancelled"))
        && kind == "user_message"
        && item.get("inputIntent").and_then(Value::as_str) == Some("queued_turn")
    {
        return false;
    }
    !(kind == "run_interrupt_result"
        && item.get("nodeId").is_some_and(|node_id| !node_id.is_null())
        && run_id.is_some_and(|run_id| {
            superseded_roots.get(run_id).is_some_and(|roots| {
                roots.contains(
                    item.get("nodeId")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
            }) && !interrupt_runs.contains(run_id)
        }))
}

/// `ProjectionStore.buildVisibleTurnItems`: the inherited rows of a run fork, its fork marker and
/// the thread's own local rows, renumbered from zero.
fn build_visible_turn_items(
    conn: &rusqlite::Connection,
    thread_id: &str,
    thread: &Value,
    runs: &[Value],
    attempts: &[Value],
    turn_items: &[Value],
    seen: &HashSet<String>,
    missing_source: MissingForkSource,
) -> Result<Vec<Value>, SqliteError> {
    let fork = inherited_run_fork(thread);
    let source = match fork.as_ref() {
        Some((source_thread_id, _)) if !seen.contains(source_thread_id) => {
            // The source is read with this thread marked seen, so a fork cycle stops here.
            let mut seen_with_self = HashSet::with_capacity(seen.len() + 1);
            seen_with_self.insert(thread_id.to_owned());
            seen_with_self.extend(seen.iter().cloned());
            let source =
                read_thread_projection(conn, source_thread_id, &seen_with_self, missing_source)?;
            if source.is_none() && missing_source == MissingForkSource::Fail {
                return Err(SqliteError::InvalidColumn {
                    column: "thread_id".to_owned(),
                    reason: format!(
                        "no orchestration projection exists for thread {source_thread_id}"
                    ),
                });
            }
            source
        }
        _ => None,
    };
    let mut rows: Vec<VisibleRow> = Vec::new();
    if let (Some((source_thread_id, source_run_id)), Some(source)) = (fork, source) {
        let inherited_run_ids = fork_source_run_ids(conn, thread_id)?;
        rows.extend(inherited_rows(
            &source,
            &source_thread_id,
            &source_run_id,
            &inherited_run_ids,
        ));
        rows.push(fork_marker_row(thread, &source_thread_id, &source_run_id));
    }
    for item in visible_items(runs, attempts, turn_items) {
        rows.push(local_row(item));
    }
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(position, row)| row.with_position(position))
        .collect())
}

/// One `OrchestrationV2ProjectedTurnItem` row before its position is assigned.
struct VisibleRow {
    /// `"local"`, `"inherited"` or `"synthetic"`.
    visibility: &'static str,
    /// The thread the item lives in.
    source_thread_id: Value,
    /// The item's id in that thread.
    source_item_id: Value,
    /// The turn item itself.
    item: Value,
}

impl VisibleRow {
    /// The same row under another visibility label.
    fn with_visibility(self, visibility: &'static str) -> Self {
        Self { visibility, ..self }
    }

    /// The wire row with its `position` first, in contract key order.
    fn with_position(self, position: usize) -> Value {
        let mut row = Map::new();
        row.insert("position".to_owned(), Value::from(position));
        row.insert("visibility".to_owned(), Value::from(self.visibility));
        row.insert("sourceThreadId".to_owned(), self.source_thread_id);
        row.insert("sourceItemId".to_owned(), self.source_item_id);
        row.insert("item".to_owned(), self.item);
        Value::Object(row)
    }
}

/// One of the thread's own rows: its `local` visibility and its stored ids.
fn local_row(item: &Value) -> VisibleRow {
    VisibleRow {
        visibility: "local",
        source_thread_id: item.get("threadId").cloned().unwrap_or(Value::Null),
        source_item_id: item.get("id").cloned().unwrap_or(Value::Null),
        item: item.clone(),
    }
}

/// `ProjectionStore.inheritedRunFork`: the run fork a thread inherits history from, if any.
fn inherited_run_fork(thread: &Value) -> Option<(String, String)> {
    let forked = thread.get("forkedFrom")?;
    if forked.get("type").and_then(Value::as_str) != Some("run") {
        return None;
    }
    if thread
        .get("lineage")
        .and_then(|lineage| lineage.get("sideChat"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return None;
    }
    let source_thread_id = forked.get("threadId").and_then(Value::as_str)?.to_owned();
    let source_run_id = forked.get("runId").and_then(Value::as_str)?.to_owned();
    Some((source_thread_id, source_run_id))
}

/// `ProjectionStore.getForkSourceRunIds`: the forked thread's inherited run ids.
fn fork_source_run_ids(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Result<Vec<String>, SqliteError> {
    let ids = conn
        .query_row(FORK_SOURCE_RUN_IDS_SQL, [thread_id], |row| {
            row.get::<_, Option<String>>(0)
        })
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(SqliteError::Sqlite(other)),
        })?
        .flatten()
        .unwrap_or_else(|| "[]".to_owned());
    serde_json::from_str(&ids).map_err(|source| SqliteError::InvalidJson {
        column: "fork_run_ids_json".to_owned(),
        source,
    })
}

/// `ProjectionStore.visibleTurnItemsThroughRun`: the source's inherited and local prefixes up to
/// the fork run, as rows without positions.
fn inherited_rows(
    source: &Map<String, Value>,
    source_thread_id: &str,
    source_run_id: &str,
    inherited_run_ids: &[String],
) -> Vec<VisibleRow> {
    let array = |key: &str| -> Vec<Value> {
        source
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let source_runs = array("runs");
    let Some(source_run) = source_runs
        .iter()
        .find(|run| run.get("id").and_then(Value::as_str) == Some(source_run_id))
    else {
        return Vec::new();
    };
    let mut rows: Vec<VisibleRow> = Vec::new();
    // `inheritedPrefix`: the source's own transcript rows that belong to another thread or are
    // themselves a fork marker.
    for row in array("visibleTurnItems") {
        let item = row.get("item").cloned().unwrap_or(Value::Null);
        let foreign = item.get("threadId").and_then(Value::as_str) != Some(source_thread_id);
        let is_fork = item.get("type").and_then(Value::as_str) == Some("fork");
        if foreign || is_fork {
            rows.push(VisibleRow {
                visibility: "inherited",
                source_thread_id: row.get("sourceThreadId").cloned().unwrap_or(Value::Null),
                source_item_id: row.get("sourceItemId").cloned().unwrap_or(Value::Null),
                item,
            });
        }
    }
    // `localPrefix`: the source's own items visible under the inherited visibility rules that sit
    // at or before the fork run.
    let membership: HashSet<&str> = inherited_run_ids.iter().map(String::as_str).collect();
    let fork_ordinal = source_run.get("ordinal").and_then(Value::as_i64);
    let v1_import = source
        .get("thread")
        .and_then(|thread| thread.get("historyOrigin"))
        .and_then(Value::as_str)
        == Some("v1_import");
    let attempts = source
        .get("attempts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let adjusted = inherited_visibility_runs(&source_runs, &attempts);
    let source_items = array("turnItems");
    for item in visible_items(&adjusted, &attempts, &source_items) {
        let keep = match item.get("runId").and_then(Value::as_str) {
            None => v1_import,
            Some(run_id) => {
                membership.contains(run_id)
                    && fork_ordinal.is_some_and(|fork_ordinal| {
                        source_runs
                            .iter()
                            .find_map(|run| {
                                (run.get("id").and_then(Value::as_str) == Some(run_id))
                                    .then(|| run.get("ordinal").and_then(Value::as_i64))?
                            })
                            .is_some_and(|ordinal| ordinal <= fork_ordinal)
                    })
            }
        };
        if keep {
            rows.push(local_row(item).with_visibility("inherited"));
        }
    }
    rows
}

/// `ProjectionStore.createInheritedTurnItemVisibility`'s run list: a rolled-back run stays as a
/// cancelled run when an attempt of it was cancelled, and leaves the list otherwise.
fn inherited_visibility_runs(runs: &[Value], attempts: &[Value]) -> Vec<Value> {
    let cancelled: HashSet<&str> = attempts
        .iter()
        .filter(|attempt| attempt.get("status").and_then(Value::as_str) == Some("cancelled"))
        .filter_map(|attempt| attempt.get("runId").and_then(Value::as_str))
        .collect();
    runs.iter()
        .filter_map(|run| match run.get("status").and_then(Value::as_str) {
            Some("rolled_back") => {
                let id = run.get("id").and_then(Value::as_str)?;
                if !cancelled.contains(id) {
                    return None;
                }
                let mut adjusted = run.clone();
                adjusted
                    .as_object_mut()?
                    .insert("status".to_owned(), Value::from("cancelled"));
                Some(adjusted)
            }
            _ => Some(run.clone()),
        })
        .collect()
}

/// `ProjectionStore.makeForkMarkerTurnItem`: the synthetic fork row, in contract key order.
fn fork_marker_row(thread: &Value, source_thread_id: &str, source_run_id: &str) -> VisibleRow {
    let thread_id = thread.get("id").and_then(Value::as_str).unwrap_or_default();
    let created_at = thread.get("createdAt").cloned().unwrap_or(Value::Null);
    let marker_id = format!("turn-item:fork:{thread_id}");
    let mut item = Map::new();
    item.insert("id".to_owned(), Value::String(marker_id.clone()));
    item.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
    item.insert("runId".to_owned(), Value::Null);
    item.insert("nodeId".to_owned(), Value::Null);
    item.insert("providerTurnId".to_owned(), Value::Null);
    item.insert("nativeItemRef".to_owned(), Value::Null);
    item.insert("parentItemId".to_owned(), Value::Null);
    item.insert("ordinal".to_owned(), Value::from(0));
    item.insert("status".to_owned(), Value::from("completed"));
    item.insert("title".to_owned(), Value::from("Forked from conversation"));
    item.insert("startedAt".to_owned(), Value::Null);
    item.insert("completedAt".to_owned(), created_at.clone());
    item.insert("updatedAt".to_owned(), created_at);
    item.insert("type".to_owned(), Value::from("fork"));
    let mut source = Map::new();
    source.insert("type".to_owned(), Value::from("run"));
    source.insert(
        "threadId".to_owned(),
        Value::String(source_thread_id.to_owned()),
    );
    source.insert("runId".to_owned(), Value::String(source_run_id.to_owned()));
    item.insert("source".to_owned(), Value::Object(source));
    item.insert(
        "targetThreadId".to_owned(),
        Value::String(thread_id.to_owned()),
    );
    VisibleRow {
        visibility: "synthetic",
        source_thread_id: Value::String(source_thread_id.to_owned()),
        source_item_id: Value::String(marker_id),
        item: Value::Object(item),
    }
}

/// `ThreadManagementService.getThreadTitles`: the titles of the threads that exist and are not
/// deleted, keyed by thread id. An unknown or deleted id is absent.
///
/// # Errors
/// A failed statement, or a thread row whose title is not text.
pub fn thread_titles(
    conn: &rusqlite::Connection,
    thread_ids: &[String],
) -> Result<Map<String, Value>, SqliteError> {
    let mut titles = Map::new();
    if thread_ids.is_empty() {
        return Ok(titles);
    }
    let ids: Vec<String> = thread_ids.to_vec();
    let list = serde_json::to_string(&ids).map_err(|source| SqliteError::InvalidJson {
        column: "threadIds".to_owned(),
        source,
    })?;
    let mut stmt = conn.prepare(
        "SELECT thread_id, title FROM orchestration_v2_projection_threads \
         WHERE deleted_at IS NULL AND thread_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = stmt
        .query_map([&list], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    for (thread_id, title) in rows {
        titles.insert(thread_id, Value::String(title));
    }
    Ok(titles)
}

#[cfg(test)]
// reason: a fixture read is allowed to fail loudly; a broken golden is a test failure, not a panic.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A copy of the golden shell database, so the reads never write to the fixture.
    fn fixture() -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shell_reference.sqlite");
        std::fs::copy(
            t3_parity_harness::golden_path("orchestration/shell_reference.sqlite"),
            &path,
        )
        .expect("copy golden shell database");
        let conn = rusqlite::Connection::open(path).expect("open golden shell database");
        (dir, conn)
    }

    /// Every thread id the projection holds.
    fn thread_ids(conn: &rusqlite::Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT thread_id FROM orchestration_v2_projection_threads ORDER BY thread_id")
            .expect("statement");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("thread ids")
            .collect::<rusqlite::Result<Vec<String>>>()
            .expect("thread ids")
    }

    /// One table's row count for a thread.
    fn row_count(conn: &rusqlite::Connection, table: &str, thread_id: &str, column: &str) -> usize {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1");
        let count = conn
            .query_row(&sql, [thread_id], |row| row.get::<_, i64>(0))
            .expect("row count");
        usize::try_from(count).expect("a row count")
    }

    /// The rows of one `payload_json` column, as stored.
    fn stored(
        conn: &rusqlite::Connection,
        table: &str,
        thread_id: &str,
        column: &str,
    ) -> Vec<Value> {
        let sql = format!("SELECT payload_json FROM {table} WHERE {column} = ?1");
        conn.prepare(&sql)
            .expect("statement")
            .query_map([thread_id], |row| row.get::<_, String>(0))
            .expect("rows")
            .collect::<Result<Vec<String>, rusqlite::Error>>()
            .expect("payload rows")
            .iter()
            .map(|text| serde_json::from_str(text).expect("payload json"))
            .collect()
    }

    #[test]
    // reason: the golden round-trip is one pass over the reference's threads.
    #[allow(clippy::too_many_lines)]
    fn every_thread_of_the_reference_reads_its_projection() {
        let (_dir, conn) = fixture();
        let ids = thread_ids(&conn);
        assert!(!ids.is_empty(), "case the golden database holds threads");
        let mut checked = 0;
        for thread_id in &ids {
            let projection = load_thread_projection(&conn, thread_id, MissingForkSource::Fail)
                .expect("projection read")
                .unwrap_or_else(|| panic!("case {thread_id} has a projection"));
            let keys: Vec<&str> = projection.keys().map(String::as_str).collect();
            assert_eq!(
                keys, PROJECTION_KEYS,
                "case {thread_id} keys follow the wire schema"
            );
            assert_eq!(
                projection["thread"],
                stored(
                    &conn,
                    "orchestration_v2_projection_threads",
                    thread_id,
                    "thread_id"
                )
                .into_iter()
                .next()
                .expect("the thread row"),
                "case {thread_id} carries its stored thread payload"
            );
            assert_eq!(
                projection["updatedAt"], projection["thread"]["updatedAt"],
                "case {thread_id} updatedAt is the thread's"
            );
            for (key, table, column) in [
                ("runs", "orchestration_v2_projection_runs", "thread_id"),
                (
                    "attempts",
                    "orchestration_v2_projection_run_attempts",
                    "thread_id",
                ),
                ("nodes", "orchestration_v2_projection_nodes", "thread_id"),
                (
                    "subagents",
                    "orchestration_v2_projection_subagents",
                    "thread_id",
                ),
                (
                    "providerTurns",
                    "orchestration_v2_projection_provider_turns",
                    "thread_id",
                ),
                (
                    "runtimeRequests",
                    "orchestration_v2_projection_runtime_requests",
                    "thread_id",
                ),
                (
                    "messages",
                    "orchestration_v2_projection_messages",
                    "thread_id",
                ),
                ("plans", "orchestration_v2_projection_plans", "thread_id"),
                ("turnItems", TURN_ITEMS, "thread_id"),
                (
                    "checkpointScopes",
                    "orchestration_v2_projection_checkpoint_scopes",
                    "thread_id",
                ),
                (
                    "checkpoints",
                    "orchestration_v2_projection_checkpoints",
                    "thread_id",
                ),
                (
                    "contextHandoffs",
                    "orchestration_v2_projection_context_handoffs",
                    "thread_id",
                ),
            ] {
                assert_eq!(
                    projection[key].as_array().map_or(0, Vec::len),
                    row_count(&conn, table, thread_id, column),
                    "case {thread_id} {key} carries every stored row"
                );
            }
            // Every payload travels as stored, and the rows arrive in the wire's order.
            let mut by_ordinal = stored(&conn, TURN_ITEMS, thread_id, "thread_id");
            by_ordinal.sort_by_key(|item| item["ordinal"].as_i64().expect("ordinal"));
            assert_eq!(
                projection["turnItems"].as_array(),
                Some(&by_ordinal),
                "case {thread_id} turn items follow their ordinals"
            );
            let visible = projection["visibleTurnItems"]
                .as_array()
                .expect("visible turn items");
            // The reference holds no held or rolled-back run, so nothing is hidden.
            assert_eq!(
                visible.len(),
                projection["turnItems"].as_array().map_or(0, Vec::len),
                "case {thread_id} shows every turn item of its thread"
            );
            for item in visible {
                assert_eq!(
                    item["visibility"],
                    json!("local"),
                    "case {thread_id} visibility"
                );
                assert_eq!(
                    item["sourceThreadId"], *thread_id,
                    "case {thread_id} visible item names its thread"
                );
            }
            let positions: Vec<i64> = visible
                .iter()
                .map(|item| item["position"].as_i64().expect("position"))
                .collect();
            let expected: Vec<i64> = (0..positions.len())
                .map(|position| i64::try_from(position).expect("position"))
                .collect();
            assert_eq!(
                positions, expected,
                "case {thread_id} positions run in order"
            );
            checked += 1;
        }
        assert_eq!(checked, ids.len(), "case every thread was read");
    }

    /// A migrated empty database, for the fork and query-plan cases.
    fn migrated() -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.sqlite");
        let mut conn = rusqlite::Connection::open(&path).expect("open a fresh database");
        crate::migrations::run_all(&mut conn).expect("migrate the database");
        (dir, conn)
    }

    /// One `orchestration_v2_projection_threads` row.
    fn insert_thread(conn: &rusqlite::Connection, thread_id: &str, payload: &Value) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (
               thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
               created_at, updated_at, payload_json
             ) VALUES (?1, 'project-1', 'Thread', 'codex', 'approval-required', 'default',
               '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', ?2)",
            rusqlite::params![thread_id, payload.to_string()],
        )
        .expect("insert the thread");
    }

    /// One `orchestration_v2_projection_runs` row.
    fn insert_run(conn: &rusqlite::Connection, thread_id: &str, run_id: &str, ordinal: i64) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (
               run_id, thread_id, ordinal, provider, status, requested_at, payload_json
             ) VALUES (?1, ?2, ?3, 'codex', 'completed', '2026-01-01T00:00:00.000Z', ?4)",
            rusqlite::params![
                run_id,
                thread_id,
                ordinal,
                json!({ "id": run_id, "threadId": thread_id, "ordinal": ordinal, "status": "completed" }).to_string(),
            ],
        )
        .expect("insert the run");
    }

    /// One `orchestration_v2_projection_turn_items` row.
    fn insert_item(
        conn: &rusqlite::Connection,
        thread_id: &str,
        item_id: &str,
        run_id: Option<&str>,
        ordinal: i64,
    ) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_turn_items (
               turn_item_id, thread_id, run_id, ordinal, type, status, updated_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, 'assistant_message', 'completed',
               '2026-01-01T00:00:00.000Z', ?5)",
            rusqlite::params![
                item_id,
                thread_id,
                run_id,
                ordinal,
                json!({
                    "id": item_id,
                    "threadId": thread_id,
                    "runId": run_id,
                    "ordinal": ordinal,
                    "type": "assistant_message",
                    "status": "completed",
                })
                .to_string(),
            ],
        )
        .expect("insert the turn item");
    }

    /// A forked thread's payload: `forkedFrom` names the source run, `side_chat` opts out.
    fn fork_thread_payload(
        thread_id: &str,
        source_thread_id: &str,
        source_run_id: &str,
        side_chat: bool,
    ) -> Value {
        json!({
            "id": thread_id,
            "createdAt": "2026-01-02T00:00:00.000Z",
            "updatedAt": "2026-01-02T00:00:00.000Z",
            "forkedFrom": { "type": "run", "threadId": source_thread_id, "runId": source_run_id },
            "lineage": { "sideChat": side_chat },
        })
    }

    /// The fork marker row the reducer-side builder must produce, in contract key order.
    fn expected_fork_marker() -> Value {
        json!({
            "id": "turn-item:fork:thread-fork",
            "threadId": "thread-fork",
            "runId": null,
            "nodeId": null,
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 0,
            "status": "completed",
            "title": "Forked from conversation",
            "startedAt": null,
            "completedAt": "2026-01-02T00:00:00.000Z",
            "updatedAt": "2026-01-02T00:00:00.000Z",
            "type": "fork",
            "source": { "type": "run", "threadId": "thread-src", "runId": "run-1" },
            "targetThreadId": "thread-fork",
        })
    }

    #[test]
    fn a_run_fork_inherits_the_source_items_up_to_the_fork_run() {
        let (_dir, conn) = migrated();
        insert_thread(
            &conn,
            "thread-src",
            &json!({ "id": "thread-src", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" }),
        );
        insert_run(&conn, "thread-src", "run-1", 1);
        insert_run(&conn, "thread-src", "run-2", 2);
        insert_item(&conn, "thread-src", "item-1", Some("run-1"), 1);
        insert_item(&conn, "thread-src", "item-2", Some("run-2"), 2);
        insert_thread(
            &conn,
            "thread-fork",
            &fork_thread_payload("thread-fork", "thread-src", "run-1", false),
        );
        insert_item(&conn, "thread-fork", "item-3", None, 1);

        let projection = load_thread_projection(&conn, "thread-fork", MissingForkSource::Fail)
            .expect("read")
            .expect("the fork has a projection");
        let visible = projection["visibleTurnItems"]
            .as_array()
            .expect("visible turn items");
        assert_eq!(
            visible.len(),
            3,
            "case inherited + marker + local: {visible:?}"
        );
        assert_eq!(
            visible[0]["position"],
            json!(0),
            "case the inherited row opens"
        );
        assert_eq!(
            visible[0]["visibility"],
            json!("inherited"),
            "case the source item is inherited: {visible:?}"
        );
        assert_eq!(
            visible[0]["sourceItemId"],
            json!("item-1"),
            "case run 1's item is the inherited one: {visible:?}"
        );
        assert_eq!(
            visible[0]["sourceThreadId"],
            json!("thread-src"),
            "case the inherited row names its source thread"
        );
        assert!(
            visible
                .iter()
                .all(|row| row["sourceItemId"] != json!("item-2")),
            "case run 2 sits after the fork run and stays out: {visible:?}"
        );
        assert_eq!(
            visible[1]["visibility"],
            json!("synthetic"),
            "case the marker row: {visible:?}"
        );
        assert_eq!(
            visible[1]["sourceThreadId"],
            json!("thread-src"),
            "case the marker names the source thread"
        );
        assert_eq!(
            visible[1]["sourceItemId"],
            json!("turn-item:fork:thread-fork"),
            "case the marker's source item id"
        );
        assert_eq!(
            &visible[1]["item"],
            &expected_fork_marker(),
            "case the marker item's exact shape"
        );
        assert_eq!(
            visible[2]["visibility"],
            json!("local"),
            "case the fork's own item is local: {visible:?}"
        );
        assert_eq!(
            visible[2]["sourceItemId"],
            json!("item-3"),
            "case the local row is the fork's own item"
        );
        let positions: Vec<i64> = visible
            .iter()
            .map(|row| row["position"].as_i64().expect("position"))
            .collect();
        assert_eq!(positions, vec![0, 1, 2], "case the rows renumber from zero");
    }

    #[test]
    fn a_side_chat_fork_and_a_missing_source_stay_local_only() {
        let (_dir, conn) = migrated();
        insert_thread(
            &conn,
            "thread-src",
            &json!({ "id": "thread-src", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" }),
        );
        insert_run(&conn, "thread-src", "run-1", 1);
        insert_item(&conn, "thread-src", "item-1", Some("run-1"), 1);
        // A side chat shows only its own rows.
        insert_thread(
            &conn,
            "thread-side",
            &fork_thread_payload("thread-side", "thread-src", "run-1", true),
        );
        insert_item(&conn, "thread-side", "item-side", None, 1);
        let side = load_thread_projection(&conn, "thread-side", MissingForkSource::Fail)
            .expect("read")
            .expect("the side chat has a projection");
        let visible = side["visibleTurnItems"].as_array().expect("visible");
        assert_eq!(
            visible.len(),
            1,
            "case the side chat keeps only its own item: {visible:?}"
        );
        assert_eq!(
            visible[0]["visibility"],
            json!("local"),
            "case local visibility"
        );
        assert_eq!(
            visible[0]["sourceItemId"],
            json!("item-side"),
            "case the side chat's own item"
        );
        // A fork whose source has no projection fails the TS read; the planner's read stays local.
        insert_thread(
            &conn,
            "thread-orphan",
            &fork_thread_payload("thread-orphan", "thread-gone", "run-gone", false),
        );
        insert_item(&conn, "thread-orphan", "item-orphan", None, 1);
        let failure = load_thread_projection(&conn, "thread-orphan", MissingForkSource::Fail)
            .expect_err("the missing source fails the read");
        assert!(
            failure.to_string().contains("thread-gone"),
            "case the error names the source: {failure}"
        );
        let orphan = load_thread_projection(&conn, "thread-orphan", MissingForkSource::LocalOnly)
            .expect("read")
            .expect("the orphan fork has a projection");
        let visible = orphan["visibleTurnItems"].as_array().expect("visible");
        assert_eq!(
            visible.len(),
            1,
            "case a missing source inherits nothing: {visible:?}"
        );
        assert_eq!(
            visible[0]["visibility"],
            json!("local"),
            "case no marker row appears"
        );
    }

    #[test]
    fn the_provider_thread_read_never_scans_the_provider_threads_table() {
        let (_dir, conn) = migrated();
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {PROVIDER_THREADS_SQL}"))
            .expect("the query plan");
        let details: Vec<String> = stmt
            .query_map(["thread-1"], |row| row.get(3))
            .expect("plan rows")
            .collect::<rusqlite::Result<Vec<String>>>()
            .expect("plan rows");
        assert!(!details.is_empty(), "case the planner answered");
        for detail in &details {
            assert!(
                !detail.starts_with("SCAN orchestration_v2_projection_provider_threads"),
                "case the provider_threads table is never scanned, got {detail}"
            );
        }
    }

    #[test]
    fn a_missing_thread_reads_as_none() {
        let (_dir, conn) = fixture();
        let missing =
            load_thread_projection(&conn, "thread-that-never-existed", MissingForkSource::Fail)
                .expect("read");
        assert!(missing.is_none(), "case a missing thread has no projection");
        let empty = load_thread_projection(&conn, "", MissingForkSource::Fail).expect("read");
        assert!(empty.is_none(), "case an empty id has no projection");
    }

    #[test]
    fn thread_titles_skip_missing_and_deleted_threads() {
        let (_dir, conn) = fixture();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-01-01T00:00:00.000Z' \
             WHERE thread_id = 'thread-deleted'",
            [],
        )
        .expect("mark deleted");
        let ids: Vec<String> = vec![
            "thread-idle".to_owned(),
            "thread-deleted".to_owned(),
            "thread-missing".to_owned(),
        ];
        let titles = thread_titles(&conn, &ids).expect("titles");
        assert!(
            titles.get("thread-idle").is_some_and(Value::is_string),
            "case a live thread reports its title, got {titles:?}"
        );
        assert!(
            titles.get("thread-deleted").is_none(),
            "case a deleted thread has no title"
        );
        assert!(
            titles.get("thread-missing").is_none(),
            "case a missing thread has no title"
        );
        assert!(
            thread_titles(&conn, &[]).expect("empty titles").is_empty(),
            "case no ids read no titles"
        );
    }

    #[test]
    fn message_order_follows_the_turn_item_that_names_it() {
        // `sortMessagesByTurnItemOrder`: ordinal first, then `createdAt`, then the message id.
        let mut ordinals = HashMap::new();
        ordinals.insert("message-early".to_owned(), 2);
        ordinals.insert("message-late".to_owned(), 1);
        let message = |id: &str, created_at: &str| json!({ "id": id, "createdAt": created_at, "role": "assistant" });
        let compare = |left: &Value, right: &Value| compare_messages(left, right, &ordinals);
        assert_eq!(
            compare(
                &message("message-late", "2026-01-01T00:00:00.000Z"),
                &message("message-early", "2026-01-02T00:00:00.000Z")
            ),
            std::cmp::Ordering::Less,
            "case a lower turn-item ordinal comes first"
        );
        assert_eq!(
            compare(
                &message("message-a", "2026-01-01T00:00:00.000Z"),
                &message("message-b", "2026-01-01T00:00:01.000Z")
            ),
            std::cmp::Ordering::Less,
            "case an unnamed message falls back to createdAt"
        );
        assert_eq!(
            compare(
                &message("b", "2026-01-01T00:00:00.000Z"),
                &message("a", "2026-01-01T00:00:00.000Z")
            ),
            std::cmp::Ordering::Greater,
            "case equal instants order by id"
        );
    }
}
