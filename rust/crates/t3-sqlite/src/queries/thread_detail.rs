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

/// Reads the `OrchestrationV2ThreadProjection` of one thread, or `None` when it has no projection.
///
/// # Errors
/// A failed statement, or a `payload_json` column that does not hold JSON.
pub fn load_thread_projection(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Result<Option<Map<String, Value>>, SqliteError> {
    // Every SELECT must see one snapshot, like `ProjectionStore`'s `sql.withTransaction`.
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let result = read_thread_projection(conn, thread_id);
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
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE (thread_id = ?1 \
           OR owner_node_id IN (\
             SELECT owner.node_id \
             FROM orchestration_v2_projection_provider_threads AS owned \
               INDEXED BY orchestration_v2_projection_provider_threads_owner_idx \
             CROSS JOIN orchestration_v2_projection_nodes AS owner \
               ON owner.node_id = owned.owner_node_id \
             WHERE owned.owner_node_id IS NOT NULL AND owner.thread_id = ?1\
           ) \
           OR provider_thread_id IN (\
             SELECT provider_thread_id FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND provider_thread_id IS NOT NULL\
           )) \
         ORDER BY COALESCE(first_run_ordinal, 0), provider_thread_id ASC",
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
    let visible_turn_items = visible_turn_items(&runs, &attempts, &turn_items);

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

/// `ProjectionStore.activeLocalTurnItems`: the items a rolled-back, queued or superseded run
/// leaves out of the transcript, with their positions and their `local` visibility.
fn visible_turn_items(runs: &[Value], attempts: &[Value], turn_items: &[Value]) -> Vec<Value> {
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
        return turn_items
            .iter()
            .enumerate()
            .map(|(position, item)| projected_item(position, item))
            .collect();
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
        if !is_visible_item(item, &statuses, &superseded_roots, &interrupt_runs) {
            continue;
        }
        out.push(projected_item(out.len(), item));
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

/// `OrchestrationV2ProjectedTurnItem` of one local item, in contract key order.
fn projected_item(position: usize, item: &Value) -> Value {
    let mut row = Map::new();
    row.insert("position".to_owned(), Value::from(position));
    row.insert("visibility".to_owned(), Value::from("local"));
    row.insert(
        "sourceThreadId".to_owned(),
        item.get("threadId").cloned().unwrap_or(Value::Null),
    );
    row.insert(
        "sourceItemId".to_owned(),
        item.get("id").cloned().unwrap_or(Value::Null),
    );
    row.insert("item".to_owned(), item.clone());
    Value::Object(row)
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
            let projection = load_thread_projection(&conn, thread_id)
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

    #[test]
    fn a_missing_thread_reads_as_none() {
        let (_dir, conn) = fixture();
        let missing = load_thread_projection(&conn, "thread-that-never-existed").expect("read");
        assert!(missing.is_none(), "case a missing thread has no projection");
        let empty = load_thread_projection(&conn, "").expect("read");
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
