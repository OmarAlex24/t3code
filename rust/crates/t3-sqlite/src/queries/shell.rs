//! The shell-thread projection: `ProjectionStore.selectShellThreadRows` and everything the
//! `OrchestrationV2ThreadShell` wire objects are built from (lane F2-01).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::error::SqliteError;
use crate::queries::projects::list_project_shells;

/// Which threads a shell snapshot covers, like `ShellSnapshotOptions.location`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellLocation {
    /// `location: 'active'`: only threads with no `archived_at`.
    Active,
    /// `location: 'archive'`: only archived threads.
    Archive,
    /// No option: both, which `ProjectionStore.getShellSnapshot()` returns.
    All,
}

impl ShellLocation {
    fn filter(self) -> &'static str {
        match self {
            ShellLocation::Active => " AND t.archived_at IS NULL",
            ShellLocation::Archive => " AND t.archived_at IS NOT NULL",
            ShellLocation::All => "",
        }
    }
}

const IDLE_COMPACTION_TEXT: &str = "/compact";

fn is_idle_compaction_message(alias: &str) -> String {
    let payload = format!("{alias}.payload_json");
    format!(
        "(
        {alias}.role = 'user'
        AND lower(trim(json_extract({payload}, '$.text'),
          char(9, 10, 11, 12, 13, 32, 160, 5760, 8192, 8193, 8194, 8195,
            8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288, 65279)
        )) = '{IDLE_COMPACTION_TEXT}'
        AND coalesce(json_array_length({payload}, '$.attachments'), 0) = 0
        AND (
          json_extract({payload}, '$.idleCompaction') IS NOT NULL
          OR (
            json_extract({payload}, '$.createdBy') = 'agent'
            AND json_extract({payload}, '$.creationSource') = 'server'
          )
        )
      )"
    )
}

fn is_silent_shell_run(alias: &str) -> String {
    let run = alias.to_owned();
    format!(
        "(
        {run}.status <> 'failed'
        AND EXISTS (
          SELECT 1 FROM orchestration_v2_projection_messages prompt
          WHERE prompt.message_id = json_extract({run}.payload_json, '$.userMessageId')
            AND {idle}
        ) AND NOT EXISTS (
          SELECT 1 FROM orchestration_v2_projection_turn_items compaction
          WHERE compaction.thread_id = {run}.thread_id AND compaction.run_id = {run}.run_id
            AND compaction.type = 'compaction'
            AND compaction.status = 'failed'
        )
      )",
        idle = is_idle_compaction_message("prompt"),
    )
}

fn presented_shell_run_id(thread_id_sql: &str) -> String {
    let silent = is_silent_shell_run("candidate");
    let earlier_silent = is_silent_shell_run("earlier");
    format!(
        "(
      SELECT candidate.run_id
      FROM orchestration_v2_projection_runs candidate
      WHERE candidate.thread_id = {thread_id_sql}
        AND NOT (
          candidate.status = 'queued'
          AND json_extract(candidate.payload_json, '$.queueHeld') IS 1
        )
        AND NOT (
          candidate.status = 'cancelled'
          AND json_extract(candidate.payload_json, '$.startedAt') IS NULL
          AND candidate.completed_at IS NOT NULL
          AND EXISTS (
            SELECT 1 FROM orchestration_v2_projection_runs earlier
            WHERE earlier.thread_id = candidate.thread_id
              AND earlier.ordinal < candidate.ordinal
              AND earlier.status <> 'queued'
              AND NOT {earlier_silent}
              AND (
                earlier.completed_at IS NULL
                OR julianday(earlier.completed_at) >= julianday(candidate.completed_at)
              )
          )
        )
        AND NOT {silent}
      ORDER BY candidate.ordinal DESC, candidate.run_id DESC
      LIMIT 1
    )"
    )
}

fn is_background_wake_shell_run(alias: &str) -> String {
    let run = alias.to_owned();
    format!(
        "EXISTS (
        SELECT 1 FROM orchestration_v2_projection_messages wake
        WHERE wake.message_id = json_extract({run}.payload_json, '$.userMessageId')
          AND json_extract(wake.payload_json, '$.notification.source.kind')
            IN ('background_task', 'background_command', 'command', 'monitor')
          AND json_extract(wake.payload_json, '$.notification.source.work') IS NULL
          AND json_extract(wake.payload_json, '$.notification.outcome') = 'updated'
          AND json_extract(wake.payload_json, '$.delegatedCompletion') IS NULL
      ) AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_messages steer
        WHERE steer.run_id = {run}.run_id
          AND json_extract(steer.payload_json, '$.createdBy') = 'user'
      )"
    )
}

// reason: the SQL text mirrors `selectShellThreadRows` clause for clause.
#[allow(clippy::too_many_lines)]
fn shell_thread_rows_sql(
    location: ShellLocation,
    thread_ids: bool,
    include_deleted: bool,
) -> String {
    let deleted = if include_deleted {
        "1 = 1"
    } else {
        "t.deleted_at IS NULL"
    };
    let ids = if thread_ids {
        " AND t.thread_id IN (SELECT value FROM json_each(?1))"
    } else {
        ""
    };
    let location_filter = location.filter();
    let active_silent = is_silent_shell_run("r");
    let active_run_silent = is_silent_shell_run("r");
    let later_silent = is_silent_shell_run("later");
    let presented = presented_shell_run_id("t.thread_id");
    let latest_silent = is_silent_shell_run("r");
    let latest_wake = is_background_wake_shell_run("presented");
    let blocking_wake = is_background_wake_shell_run("blocked");
    let message_idle = is_idle_compaction_message("message");
    format!(
        "SELECT
              t.thread_id,
              t.payload_json,
              t.fork_run_ids_json,
              CASE
                WHEN json_extract(t.payload_json, '$.forkedFrom.type') = 'run'
                  AND json_extract(t.payload_json, '$.lineage.sideChat') IS NOT 1
                  THEN json_extract(t.payload_json, '$.forkedFrom.threadId')
                ELSE NULL
              END AS forked_from_run_source_thread_id,
              json_extract(t.payload_json, '$.worktreePath') AS worktree_path,
              presented.run_id AS latest_run_id,
              presented.status AS latest_run_status,
              presented.requested_at AS latest_run_requested_at,
              json_extract(presented.payload_json, '$.startedAt') AS latest_run_started_at,
              presented.completed_at AS latest_run_completed_at,
              EXISTS (
                SELECT 1 FROM orchestration_v2_projection_turn_items stop_request
                  INDEXED BY orchestration_v2_projection_turn_items_stop_request_idx
                WHERE stop_request.thread_id = t.thread_id AND stop_request.run_id = presented.run_id
                  AND stop_request.type = 'run_interrupt_request' AND stop_request.status <> 'cancelled'
              ) AS latest_run_stop_requested,
              {latest_wake} AS latest_run_background_wake,
              active.run_id AS active_run_id,
              active.status AS active_run_status,
              (
                SELECT r.status
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND NOT {active_silent}
                ORDER BY r.ordinal DESC, r.run_id DESC
                LIMIT 1
              ) AS activity_run_status,
              (
                SELECT COALESCE(
                  json_extract(r.payload_json, '$.workStartedAt'),
                  json_extract(r.payload_json, '$.startedAt'),
                  r.requested_at
                )
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND NOT {active_run_silent}
                ORDER BY r.ordinal DESC, r.run_id DESC
                LIMIT 1
              ) AS activity_run_started_at,
              (
                SELECT json_extract(session.payload_json, '$.lastError')
                FROM orchestration_v2_projection_provider_session_bindings binding
                CROSS JOIN orchestration_v2_projection_provider_sessions session
                  ON session.provider_session_id = binding.provider_session_id
                WHERE binding.thread_id = t.thread_id
                  AND session.provider_instance_id = t.provider_instance_id
                ORDER BY session.updated_at DESC, session.provider_session_id DESC
                LIMIT 1
              ) AS last_error,
              (
                SELECT item.payload_json
                FROM orchestration_v2_projection_turn_items item
                WHERE presented.status = 'failed'
                  AND item.thread_id = t.thread_id
                  AND item.run_id = presented.run_id
                  AND item.type = 'error' AND item.status = 'failed'
                  AND item.node_id IS json_extract(presented.payload_json, '$.rootNodeId')
                ORDER BY item.updated_at DESC, item.ordinal DESC, item.turn_item_id DESC
                LIMIT 1
              ) AS terminal_failure_payload_json,
              blocked.run_id AS blocking_run_id,
              blocked.requested_at AS blocking_run_requested_at,
              json_extract(blocked.payload_json, '$.startedAt') AS blocking_run_started_at,
              blocked.completed_at AS blocking_run_completed_at,
              EXISTS (
                SELECT 1 FROM orchestration_v2_projection_turn_items stop_request
                  INDEXED BY orchestration_v2_projection_turn_items_stop_request_idx
                WHERE stop_request.thread_id = t.thread_id AND stop_request.run_id = blocked.run_id
                  AND stop_request.type = 'run_interrupt_request' AND stop_request.status <> 'cancelled'
              ) AS blocking_run_stop_requested,
              {blocking_wake} AS blocking_run_background_wake,
              (
                SELECT item.payload_json
                FROM orchestration_v2_projection_turn_items item
                WHERE item.thread_id = t.thread_id
                  AND item.run_id = blocked.run_id
                  AND item.type = 'error' AND item.status = 'failed'
                  AND item.node_id IS json_extract(blocked.payload_json, '$.rootNodeId')
                ORDER BY item.updated_at DESC, item.ordinal DESC, item.turn_item_id DESC
                LIMIT 1
              ) AS blocking_failure_payload_json,
              (
                SELECT request.payload_json
                FROM orchestration_v2_projection_runtime_requests request
                WHERE request.thread_id = t.thread_id
                  AND request.status = 'pending'
                ORDER BY (request.kind = 'user_input') ASC,
                  request.created_at DESC, request.runtime_request_id DESC
                LIMIT 1
              ) AS pending_request_payload_json,
              (
                SELECT secret.payload_json
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                CROSS JOIN orchestration_v2_projection_turn_items secret
                  INDEXED BY orchestration_v2_projection_turn_items_thread_run_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND secret.thread_id = t.thread_id AND secret.run_id = r.run_id
                  AND secret.type = 'secret_request' AND secret.status = 'waiting'
                ORDER BY secret.updated_at DESC, secret.turn_item_id DESC
                LIMIT 1
              ) AS pending_secret_request_payload_json,
              (
                SELECT link.payload_json
                FROM orchestration_v2_projection_turn_items link
                  INDEXED BY orchestration_v2_projection_turn_items_waiting_link_idx
                WHERE link.thread_id = t.thread_id
                  AND link.type = 'link_request' AND link.status = 'waiting'
                  AND NOT EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_runs later
                    WHERE later.thread_id = t.thread_id AND later.status = 'completed'
                      AND later.requested_at > COALESCE(
                        json_extract(link.payload_json, '$.startedAt'), link.updated_at
                      )
                      AND NOT {later_silent}
                  )
                ORDER BY link.updated_at DESC, link.turn_item_id DESC
                LIMIT 1
              ) AS pending_link_request_payload_json,
              (
                SELECT message.updated_at
                FROM orchestration_v2_projection_messages message
                WHERE message.thread_id = t.thread_id
                  AND message.role = 'user'
                  AND NOT {message_idle}
                ORDER BY message.updated_at DESC, message.message_id DESC
                LIMIT 1
              ) AS latest_user_message_at,
              (
                SELECT message.updated_at
                FROM orchestration_v2_projection_messages message
                WHERE message.thread_id = t.thread_id
                  AND message.role = 'user'
                  AND json_extract(message.payload_json, '$.createdBy') = 'user'
                  AND json_extract(message.payload_json, '$.scheduledTaskId') IS NULL
                  AND NOT {message_idle}
                ORDER BY message.updated_at DESC, message.message_id DESC
                LIMIT 1
              ) AS latest_user_authored_message_at,
              EXISTS (
                SELECT 1
                FROM orchestration_v2_projection_plans plan
                WHERE plan.thread_id = t.thread_id
                  AND plan.kind = 'proposed_plan'
                  AND plan.status = 'active'
              ) AS has_actionable_proposed_plan
            FROM orchestration_v2_projection_threads t
            LEFT JOIN orchestration_v2_projection_runs active ON active.run_id = (
              SELECT r.run_id
              FROM orchestration_v2_projection_runs r
                INDEXED BY orchestration_v2_projection_runs_thread_status_idx
              WHERE r.thread_id = t.thread_id
                AND r.status IN ('preparing', 'starting', 'running')
                AND NOT {latest_silent}
              ORDER BY r.ordinal DESC, r.run_id DESC
              LIMIT 1
            )
            LEFT JOIN orchestration_v2_projection_runs presented
              ON presented.run_id = {presented}
            LEFT JOIN orchestration_v2_projection_runs blocked ON blocked.run_id = (
              SELECT candidate.run_id
              FROM orchestration_v2_projection_runs candidate
              WHERE candidate.thread_id = t.thread_id
                AND candidate.status <> 'queued'
                AND NOT (
                  candidate.status = 'cancelled'
                  AND json_extract(candidate.payload_json, '$.startedAt') IS NULL
                )
              ORDER BY candidate.completed_at IS NULL DESC, candidate.completed_at DESC,
                candidate.ordinal DESC, candidate.run_id DESC
              LIMIT 1
            ) AND blocked.status = 'failed'
            WHERE {deleted}{ids}{location_filter}
            ORDER BY t.updated_at ASC, t.thread_id ASC"
    )
}

const SHELL_RUN_ROWS_FOR: &str = "SELECT thread_id, run_id, ordinal,
              CASE WHEN status = 'rolled_back' THEN completed_at END AS rolled_back_at
            FROM orchestration_v2_projection_runs
            WHERE thread_id IN (SELECT value FROM json_each(?1))";

const SHELL_RUN_ITEM_COUNTS: &str = "SELECT per_run.thread_id, per_run.run_key AS run_id,
          per_run.item_count - CASE
            WHEN EXISTS (
              SELECT 1
              FROM orchestration_v2_projection_runs AS run
                INDEXED BY orchestration_v2_projection_runs_run_status_idx
              WHERE run.run_id = per_run.run_key
                AND (
                  run.status IN ('queued', 'cancelled')
                  OR (
                    run.status = 'rolled_back'
                    AND EXISTS (
                      SELECT 1
                      FROM orchestration_v2_projection_run_attempts AS attempt
                      WHERE attempt.run_id = run.run_id
                        AND attempt.status = 'cancelled'
                    )
                  )
                )
            ) THEN (
              SELECT COUNT(*)
              FROM orchestration_v2_projection_turn_items AS held
                INDEXED BY orchestration_v2_projection_turn_items_queued_input_idx
              WHERE held.run_id = per_run.run_key
                AND held.type = 'user_message'
                AND json_valid(held.payload_json)
                AND json_extract(held.payload_json, '$.inputIntent') = 'queued_turn'
                AND NOT EXISTS (
                  SELECT 1 FROM orchestration_v2_projection_runs AS started
                  WHERE started.run_id = held.run_id
                    AND started.status <> 'queued'
                    AND json_extract(started.payload_json, '$.startedAt') IS NOT NULL
                )
            )
            ELSE 0
          END AS item_count
        FROM orchestration_v2_projection_turn_item_counts AS per_run
        WHERE per_run.run_key <> '' AND per_run.thread_id IN (SELECT value FROM json_each(?1))";

const SHELL_ITEM_COUNTS: &str = "SELECT totals.thread_id,
          totals.item_count - COALESCE((
            SELECT SUM(CASE WHEN r.status = 'rolled_back' THEN counts.item_count ELSE (
              SELECT COUNT(*)
              FROM orchestration_v2_projection_turn_items held
              INDEXED BY orchestration_v2_projection_turn_items_queued_input_idx
              WHERE held.run_id = counts.run_key
                AND held.type = 'user_message'
                AND json_valid(held.payload_json)
                AND json_extract(held.payload_json, '$.inputIntent') = 'queued_turn'
                AND NOT EXISTS (
                  SELECT 1 FROM orchestration_v2_projection_runs AS started
                  WHERE started.run_id = held.run_id
                    AND started.status <> 'queued'
                    AND json_extract(started.payload_json, '$.startedAt') IS NOT NULL
                )
            ) END)
            FROM orchestration_v2_projection_runs r
              INDEXED BY orchestration_v2_projection_runs_hidden_items_idx
            JOIN orchestration_v2_projection_turn_item_counts counts
              ON counts.thread_id = r.thread_id AND counts.run_key = r.run_id
            WHERE r.thread_id = totals.thread_id
              AND r.status IN ('rolled_back', 'queued', 'cancelled')
          ), 0) AS item_count,
          COALESCE((
            SELECT runless.item_count
            FROM orchestration_v2_projection_turn_item_counts runless
            WHERE runless.thread_id = totals.thread_id AND runless.run_key = ''
          ), 0) AS runless_item_count
        FROM orchestration_v2_projection_thread_item_counts totals
        WHERE totals.thread_id IN (SELECT value FROM json_each(?1))";

/// `selectShellProviderThreadRows(threadIds)`: only the provider threads of the ids read.
const SHELL_PROVIDER_THREAD_ROWS: &str = "SELECT thread_id, payload_json
            FROM orchestration_v2_projection_provider_threads
            WHERE thread_id IN (SELECT value FROM json_each(?1))";

const SHELL_PENDING_TURN_ITEMS: &str =
    "SELECT i.thread_id, i.payload_json, p.provider_instance_id AS owning_provider_instance_id,
        0 AS owed_delivery
      FROM orchestration_v2_projection_turn_items i
        INDEXED BY orchestration_v2_projection_turn_items_shell_pending_idx
      LEFT JOIN orchestration_v2_projection_provider_threads p
        ON p.provider_thread_id = i.provider_thread_id
      LEFT JOIN orchestration_v2_projection_runs r
        ON r.run_id = i.run_id
      WHERE i.type IN ('command_execution', 'dynamic_tool', 'subagent')
        AND i.status NOT IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND (i.run_id IS NULL OR r.status <> 'rolled_back')
        AND i.thread_id IN (SELECT value FROM json_each(?1))
      UNION ALL
      SELECT i.thread_id, json_set(i.payload_json, '$.status', 'waiting') AS payload_json,
        NULL AS owning_provider_instance_id,
        1 AS owed_delivery
      FROM orchestration_v2_projection_subagents task
        INDEXED BY orchestration_v2_projection_subagents_settled_idx
      CROSS JOIN orchestration_v2_projection_runs r ON r.run_id = task.run_id
      CROSS JOIN orchestration_v2_projection_turn_items i
        INDEXED BY orchestration_v2_projection_turn_items_node_ordinal_idx
        ON i.node_id = task.subagent_id AND i.thread_id = task.thread_id AND i.type = 'subagent'
      WHERE task.status IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND r.status <> 'rolled_back'
        AND task.completion_delivery_state IN ('claimed', 'pending')
        AND task.origin = 'app_owned'
        AND task.thread_id IN (SELECT value FROM json_each(?1))
        AND i.status IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND json_extract(r.payload_json, '$.delegatedCompletion.disposition') = 'open'
        AND json_extract(r.payload_json, '$.delegatedCompletion.delivery.messageId') IS NOT NULL";

const SHELL_PENDING_TURN_ITEMS_ACTIVE: &str = "UNION ALL
        SELECT i.thread_id, i.payload_json, NULL AS owning_provider_instance_id,
          0 AS owed_delivery
        FROM orchestration_v2_projection_turn_items i
        WHERE i.run_id IN (SELECT value FROM json_each(?2))
          AND i.type IN ('file_change', 'file_search', 'web_search', 'compaction')
          AND i.status IN ('running', 'waiting')";

/// `OrchestrationEventStore.latestApplicationSequence`: the snapshot sequence `ws.ts` reports.
pub fn latest_application_sequence(conn: &rusqlite::Connection) -> Result<i64, SqliteError> {
    max_event_sequence(
        conn,
        "aggregate_kind = 'project' \
            OR (application_event_version = 2 AND aggregate_kind = 'thread')",
    )
}

/// The thread-only `MAX(sequence)` that `read_shell_snapshot` reports.
fn latest_thread_sequence(conn: &rusqlite::Connection) -> Result<i64, SqliteError> {
    max_event_sequence(
        conn,
        "application_event_version = 2 AND aggregate_kind = 'thread'",
    )
}

fn max_event_sequence(conn: &rusqlite::Connection, predicate: &str) -> Result<i64, SqliteError> {
    let sql = format!("SELECT MAX(sequence) FROM orchestration_events WHERE {predicate}");
    let sequence: Option<i64> = conn.query_row(&sql, [], |row| row.get(0))?;
    Ok(sequence.unwrap_or(0))
}

/// The `OrchestrationV2ThreadShellSnapshot` wire object for `location`, keyed in schema order.
pub fn read_shell_snapshot(
    conn: &rusqlite::Connection,
    location: ShellLocation,
) -> Result<Map<String, Value>, SqliteError> {
    // Every SELECT must see one snapshot, so an autocommit connection gets a read transaction;
    // a connection already inside a transaction keeps using its existing one.
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let snapshot = shell_snapshot(conn, location, latest_thread_sequence(conn)?)?;
    if let Some(transaction) = transaction {
        transaction.commit()?;
    }
    Ok(snapshot)
}

/// The `orchestration.getArchivedShellSnapshot` success value.
pub fn archived_shell_snapshot(
    conn: &rusqlite::Connection,
) -> Result<Map<String, Value>, SqliteError> {
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let result = (|| -> Result<Map<String, Value>, SqliteError> {
        let snapshot = shell_snapshot(
            conn,
            ShellLocation::Archive,
            latest_application_sequence(conn)?,
        )?;
        let threads = snapshot
            .get("archivedThreads")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut projects: Vec<Value> = Vec::new();
        for project in list_project_shells(conn)? {
            let mut enriched = project;
            enriched.insert("repositoryIdentity".to_owned(), Value::Null);
            projects.push(Value::Object(enriched));
        }
        let mut out = Map::new();
        out.insert(
            "schemaVersion".to_owned(),
            snapshot["schemaVersion"].clone(),
        );
        out.insert(
            "snapshotSequence".to_owned(),
            snapshot["snapshotSequence"].clone(),
        );
        out.insert("projects".to_owned(), Value::Array(projects));
        out.insert("threads".to_owned(), Value::Array(threads));
        Ok(out)
    })();
    match result {
        Ok(value) => {
            if let Some(transaction) = transaction {
                transaction.commit()?;
            }
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

/// `orchestration.subscribeShell` trim options (`ShellSubscriberOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellSubscriberOptions {
    /// `omitIdleSubagents`: drop idle subagent children that are not a parent of another child.
    pub omit_idle_subagents: bool,
    /// `omitOlderSettled`: keep the 25 newest settled top-level threads and count the rest.
    pub omit_older_settled: bool,
}

/// The first `orchestration.subscribeShell` item: the active snapshot with no archived threads,
/// trimmed by `options`, with `now` (an ISO instant) as the snooze clock.
pub fn subscribe_shell_snapshot(
    conn: &rusqlite::Connection,
    options: ShellSubscriberOptions,
    now: &str,
) -> Result<Map<String, Value>, SqliteError> {
    let now_ms = parse_iso_millis(now).ok_or_else(|| SqliteError::InvalidColumn {
        column: "now".to_owned(),
        reason: format!("{now} is not an ISO instant"),
    })?;
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let result = (|| -> Result<Map<String, Value>, SqliteError> {
        let mut snapshot = shell_snapshot(
            conn,
            ShellLocation::Active,
            latest_application_sequence(conn)?,
        )?;
        snapshot.insert("archivedThreads".to_owned(), json!([]));
        let mut projects: Vec<Value> = Vec::new();
        for project in list_project_shells(conn)? {
            let mut enriched = project;
            enriched.insert("repositoryIdentity".to_owned(), Value::Null);
            projects.push(Value::Object(enriched));
        }
        snapshot.insert("projects".to_owned(), Value::Array(projects));
        let threads = snapshot
            .get("threads")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let facts = shell_trim_facts(&threads);
        let kept = if options.omit_idle_subagents {
            omit_idle_subagent_shells(&threads, &facts)
        } else {
            threads.clone()
        };
        let snapshot_sequence = snapshot
            .get("snapshotSequence")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let older_settled = if options.omit_older_settled {
            let older = omit_older_settled_shells(&kept, snapshot_sequence, now_ms, &facts);
            snapshot.insert("threads".to_owned(), Value::Array(older.0));
            Some(older.1)
        } else {
            snapshot.insert("threads".to_owned(), Value::Array(kept));
            None
        };
        // `olderSettled` is declared after `projects`, so the map is rebuilt around it.
        let mut ordered = Map::new();
        for (key, value) in snapshot {
            let is_projects = key == "projects";
            ordered.insert(key, value);
            if is_projects && let Some(older_settled) = &older_settled {
                ordered.insert("olderSettled".to_owned(), older_settled.clone());
            }
        }
        let mut out = Map::new();
        out.insert("kind".to_owned(), json!("snapshot"));
        out.insert("snapshot".to_owned(), Value::Object(ordered));
        Ok(out)
    })();
    match result {
        Ok(value) => {
            if let Some(transaction) = transaction {
                transaction.commit()?;
            }
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

/// `ProjectionStore.getThreadShell`: the `OrchestrationV2ThreadShell` of every thread in
/// `thread_ids`, in the order asked, skipping an id with no projection row. Archived threads are
/// included, so a caller can tell a removal from a rename.
///
/// # Errors
/// A failed statement, or a projection row the shell wire object cannot be built from.
pub fn thread_shells(
    conn: &rusqlite::Connection,
    thread_ids: &[String],
) -> Result<Vec<Value>, SqliteError> {
    if thread_ids.is_empty() {
        return Ok(Vec::new());
    }
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let result = (|| -> Result<Vec<Value>, SqliteError> {
        let snapshot = shell_snapshot_for(
            conn,
            ShellLocation::All,
            latest_application_sequence(conn)?,
            thread_ids,
        )?;
        let mut shells: Vec<Value> = Vec::new();
        for key in ["threads", "archivedThreads"] {
            if let Some(rows) = snapshot.get(key).and_then(Value::as_array) {
                shells.extend(rows.iter().cloned());
            }
        }
        let mut out = Vec::new();
        for id in thread_ids {
            if let Some(shell) = shells
                .iter()
                .find(|shell| shell.get("id").and_then(Value::as_str) == Some(id))
            {
                out.push(shell.clone());
            }
        }
        Ok(out)
    })();
    match result {
        Ok(value) => {
            if let Some(transaction) = transaction {
                transaction.commit()?;
            }
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

/// `isListedThreadLineage`: subagents, side chats, and workflow steps are never listed.
fn is_listed_thread_lineage(lineage: &Value) -> bool {
    lineage.get("relationshipToParent").and_then(Value::as_str) != Some("subagent")
        && lineage.get("sideChat") != Some(&json!(true))
        && lineage.get("workflowStep") != Some(&json!(true))
}

/// `isLiveSubagentShell`: a child that can still need the user or hold its parent.
fn is_live_subagent_shell(thread: &Value) -> bool {
    thread
        .get("activityRunStatus")
        .is_some_and(|status| !status.is_null())
        || matches!(
            thread.get("status").and_then(Value::as_str),
            Some("queued" | "preparing" | "starting" | "running" | "waiting")
        )
        || thread
            .get("pendingRuntimeRequest")
            .is_some_and(|request| !request.is_null())
        || thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty())
}

/// `isOlderSettledThreadShell`: a settled top-level thread settled before `before_ms`.
fn is_older_settled_thread_shell(thread: &Value, before_ms: i64) -> bool {
    let lineage = thread.get("lineage").unwrap_or(&Value::Null);
    is_listed_thread_lineage(lineage)
        && thread.get("delegatedFrom").is_none_or(Value::is_null)
        && thread.get("settledOverride").and_then(Value::as_str) == Some("settled")
        && thread
            .get("settledAt")
            .and_then(Value::as_str)
            .is_some_and(|settled_at| iso_to_epoch_millis(settled_at) < before_ms)
}

/// The number of settled threads a trimmed snapshot keeps newest.
const NEWEST_SETTLED_KEPT: usize = 25;

/// `ShellTrimFacts`: what the subscriber trims read across every active row.
struct ShellTrimFacts {
    subagent_parent_ids: HashSet<String>,
    older_settled_before_ms: Option<i64>,
    older_settled_counts: Vec<(String, i64)>,
}

/// `shellTrimFacts` over the untrimmed shells. `remoteTaskParentIds` stays empty: this server has
/// no linked environments, so no thread carries remote tasks.
fn shell_trim_facts(threads: &[Value]) -> ShellTrimFacts {
    let mut subagent_parent_ids = HashSet::new();
    let mut settled_times: Vec<i64> = Vec::new();
    for thread in threads {
        let Some(lineage) = thread.get("lineage") else {
            continue;
        };
        if lineage.get("relationshipToParent").and_then(Value::as_str) == Some("subagent") {
            if let Some(parent) = lineage
                .get("parentThreadId")
                .and_then(Value::as_str)
                .filter(|parent| !parent.is_empty())
            {
                subagent_parent_ids.insert(parent.to_owned());
            }
        } else if is_listed_thread_lineage(lineage)
            && thread.get("settledOverride").and_then(Value::as_str) == Some("settled")
            && let Some(settled_at) = thread.get("settledAt").and_then(Value::as_str)
        {
            settled_times.push(iso_to_epoch_millis(settled_at));
        }
    }
    settled_times.sort_unstable_by(|left, right| right.cmp(left));
    // With fewer than 25, the oldest one is the cut, so nothing is older.
    let older_settled_before_ms = settled_times
        .get(NEWEST_SETTLED_KEPT - 1)
        .copied()
        .or(settled_times.last().copied());
    let mut older_settled_counts: Vec<(String, i64)> = Vec::new();
    if let Some(before_ms) = older_settled_before_ms {
        for thread in threads {
            if !is_older_settled_thread_shell(thread, before_ms) {
                continue;
            }
            let project_id = thread
                .get("projectId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            match older_settled_counts
                .iter_mut()
                .find(|(known, _)| *known == project_id)
            {
                Some((_, count)) => *count += 1,
                None => older_settled_counts.push((project_id, 1)),
            }
        }
    }
    ShellTrimFacts {
        subagent_parent_ids,
        older_settled_before_ms,
        older_settled_counts,
    }
}

/// `hiddenChildAncestorIds`: the threads a hidden child hangs under.
fn hidden_child_ancestor_ids(threads: &[Value]) -> HashSet<String> {
    let mut ancestor_ids = HashSet::new();
    for thread in threads {
        let Some(lineage) = thread.get("lineage") else {
            continue;
        };
        if is_listed_thread_lineage(lineage) {
            continue;
        }
        if let Some(parent) = lineage.get("parentThreadId").and_then(Value::as_str) {
            ancestor_ids.insert(parent.to_owned());
        }
        if let Some(root) = lineage.get("rootThreadId").and_then(Value::as_str) {
            ancestor_ids.insert(root.to_owned());
        }
    }
    ancestor_ids
}

/// `omitIdleSubagentShellsWith`: idle subagent children get no sidebar row.
fn omit_idle_subagent_shells(threads: &[Value], facts: &ShellTrimFacts) -> Vec<Value> {
    threads
        .iter()
        .filter(|thread| {
            thread
                .get("lineage")
                .and_then(|lineage| lineage.get("relationshipToParent"))
                != Some(&json!("subagent"))
                || is_live_subagent_shell(thread)
                || facts
                    .subagent_parent_ids
                    .contains(thread.get("id").and_then(Value::as_str).unwrap_or_default())
        })
        .cloned()
        .collect()
}

/// `omitOlderSettledShellsWith`: keep the newest settled threads and name the cut.
fn omit_older_settled_shells(
    threads: &[Value],
    snapshot_sequence: i64,
    now_ms: i64,
    facts: &ShellTrimFacts,
) -> (Vec<Value>, Value) {
    let before_ms = facts.older_settled_before_ms.unwrap_or(now_ms);
    let ancestor_ids = hidden_child_ancestor_ids(threads);
    let kept: Vec<Value> = threads
        .iter()
        .filter(|thread| {
            let thread_id = thread.get("id").and_then(Value::as_str).unwrap_or_default();
            !is_older_settled_thread_shell(thread, before_ms)
                || thread
                    .get("pinnedAt")
                    .is_some_and(|pinned| !pinned.is_null())
                || thread
                    .get("snoozedUntil")
                    .and_then(Value::as_str)
                    .is_some_and(|snoozed| iso_to_epoch_millis(snoozed) > now_ms)
                || is_live_subagent_shell(thread)
                || ancestor_ids.contains(thread_id)
        })
        .cloned()
        .collect();
    let counts: Vec<Value> = facts
        .older_settled_counts
        .iter()
        .map(|(project_id, count)| json!({ "projectId": project_id, "count": count }))
        .collect();
    let older_settled = json!({
        "before": format_iso_millis(before_ms),
        "asOfSequence": snapshot_sequence,
        "counts": counts,
    });
    (kept, older_settled)
}

fn iso_digits(raw: &str, count: usize) -> Option<(i64, &str)> {
    let bytes = raw.as_bytes();
    if bytes.len() < count {
        return None;
    }
    let mut value = 0i64;
    for &byte in &bytes[..count] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some((value, &raw[count..]))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * mp + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// `DateTime.toEpochMillis` for the ISO instants the projection stores.
fn iso_to_epoch_millis(raw: &str) -> i64 {
    parse_iso_millis(raw).unwrap_or_default()
}

/// The ISO instant `raw` in epoch milliseconds, or `None` for anything else.
fn parse_iso_millis(raw: &str) -> Option<i64> {
    let (year, rest) = iso_digits(raw, 4)?;
    let rest = rest.strip_prefix('-')?;
    let (month, rest) = iso_digits(rest, 2)?;
    let rest = rest.strip_prefix('-')?;
    let (day, rest) = iso_digits(rest, 2)?;
    let rest = rest.strip_prefix(['T', 't', ' ']).unwrap_or(rest);
    let (hour, rest) = iso_digits(rest, 2)?;
    let rest = rest.strip_prefix(':')?;
    let (minute, rest) = iso_digits(rest, 2)?;
    let mut rest = rest;
    let mut second = 0;
    let mut millis = 0;
    if let Some(after_colon) = rest.strip_prefix(':') {
        let (value, after_digits) = iso_digits(after_colon, 2)?;
        second = value;
        rest = if let Some(after_dot) = after_digits.strip_prefix('.') {
            let (value, after_digits) = iso_digits(after_dot, 3)?;
            millis = value;
            after_digits
        } else {
            after_digits
        };
    }
    let offset_millis = match rest.as_bytes().first() {
        Some(b'Z' | b'z') => {
            if rest.len() != 1 {
                return None;
            }
            0
        }
        Some(b'+' | b'-') => {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            let (hours, offset_rest) = iso_digits(&rest[1..], 2)?;
            let offset_rest = offset_rest.strip_prefix(':').unwrap_or(offset_rest);
            let (minutes, offset_rest) = iso_digits(offset_rest, 2)?;
            if !offset_rest.is_empty() {
                return None;
            }
            sign * (hours * 3600 + minutes * 60) * 1000
        }
        _ => return None,
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
        || millis > 999
    {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000
            + millis
            - offset_millis,
    )
}

/// `DateTime.formatIso`: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn format_iso_millis(epoch_millis: i64) -> String {
    let millis = epoch_millis.rem_euclid(1000);
    let seconds = epoch_millis.div_euclid(1000);
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let seconds_of_day = seconds.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        seconds_of_day / 3600,
        seconds_of_day / 60 % 60,
        seconds_of_day % 60
    )
}

/// The epoch millis of one ISO field of a shell value, for the waiting-card order.
fn epoch_millis_of(value: &Value, key: &str) -> i64 {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(iso_to_epoch_millis)
        .unwrap_or_default()
}

fn shell_snapshot(
    conn: &rusqlite::Connection,
    location: ShellLocation,
    snapshot_sequence: i64,
) -> Result<Map<String, Value>, SqliteError> {
    shell_snapshot_for(conn, location, snapshot_sequence, &[])
}

/// `shell_snapshot`, restricted to `thread_ids` and the fork sources those threads name.
// reason: `ProjectionStore.getThreadShell` and `readShellSnapshot({ threadIds })` share the
/// snapshot build; only the first `SELECT` differs.
// reason: the build is one port of `getShellSnapshot`, kept in one place.
#[allow(clippy::too_many_lines)]
fn shell_snapshot_for(
    conn: &rusqlite::Connection,
    location: ShellLocation,
    snapshot_sequence: i64,
    thread_ids: &[String],
) -> Result<Map<String, Value>, SqliteError> {
    let (target_sql, target_ids) = if thread_ids.is_empty() {
        (shell_thread_rows_sql(location, false, false), Vec::new())
    } else {
        (
            shell_thread_rows_sql(location, true, false),
            thread_ids.to_vec(),
        )
    };
    let target_rows = query_shell_thread_rows(conn, &target_sql, &target_ids)?;
    let mut states: HashMap<String, ShellThreadState> = HashMap::new();
    let mut requested: HashSet<String> = target_rows
        .iter()
        .map(|row| row.thread_id.clone())
        .collect();
    let mut by_thread: HashMap<String, ShellThreadRow> = target_rows
        .iter()
        .map(|row| (row.thread_id.clone(), row.clone()))
        .collect();
    let mut source_rows = target_rows.clone();
    loop {
        let source_ids: Vec<String> = shell_fork_source_ids(&source_rows)
            .into_iter()
            .filter(|id| !requested.contains(id))
            .collect();
        if source_ids.is_empty() {
            break;
        }
        for id in &source_ids {
            requested.insert(id.clone());
        }
        source_rows = query_shell_thread_rows(
            conn,
            &shell_thread_rows_sql(ShellLocation::All, true, true),
            &source_ids,
        )?;
        for row in &source_rows {
            by_thread.insert(row.thread_id.clone(), row.clone());
        }
    }

    let rows: Vec<ShellThreadRow> = by_thread.values().cloned().collect();
    let mut thread_ids: Vec<String> = rows.iter().map(|row| row.thread_id.clone()).collect();
    thread_ids.sort();
    let fork_source_ids = shell_fork_source_ids(&rows);
    let mut runs_by_thread: HashMap<String, HashMap<String, ShellRun>> = HashMap::new();
    let mut item_counts_by_run: HashMap<String, HashMap<String, i64>> = HashMap::new();
    if !fork_source_ids.is_empty() {
        let (runs, counts) = run_maps(conn, &fork_source_ids)?;
        runs_by_thread = runs;
        item_counts_by_run = counts;
    }
    let shell_item_counts: HashMap<String, (i64, i64)> = if thread_ids.is_empty() {
        HashMap::new()
    } else {
        shell_item_counts(conn, &thread_ids)?
    };
    let provider_threads_by_thread = provider_threads_by_thread(conn, &thread_ids)?;
    let active_run_ids: Vec<String> = rows
        .iter()
        .filter(|row| {
            row.active_run_id.is_some() && row.active_run_status.as_deref() == Some("running")
        })
        .filter_map(|row| row.active_run_id.clone())
        .collect();
    let pending_items_by_thread = if thread_ids.is_empty() {
        HashMap::new()
    } else {
        pending_turn_items_by_thread(conn, &thread_ids, &active_run_ids)?
    };

    for row in rows {
        let state = shell_thread_state(
            &row,
            &runs_by_thread,
            &item_counts_by_run,
            &shell_item_counts,
            &provider_threads_by_thread,
            &pending_items_by_thread,
        )?;
        states.insert(state.thread_id.clone(), state);
    }

    let mut shells = Vec::new();
    for row in &target_rows {
        let state = states.get(&row.thread_id).ok_or(SqliteError::WorkerGone)?;
        let visible = visible_item_count(&row.thread_id, &states, &mut HashSet::new());
        shells.push(shell_from_state(state, visible));
    }

    let (mut threads, mut archived_threads) = (Vec::new(), Vec::new());
    for shell in shells {
        let archived = !shell.get("archivedAt").is_some_and(Value::is_null);
        if archived {
            archived_threads.push(shell);
        } else {
            threads.push(shell);
        }
    }
    let mut out = Map::new();
    out.insert(
        "schemaVersion".to_owned(),
        json!(ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION),
    );
    out.insert("snapshotSequence".to_owned(), json!(snapshot_sequence));
    out.insert("threads".to_owned(), Value::Array(threads));
    out.insert("archivedThreads".to_owned(), Value::Array(archived_threads));
    Ok(out)
}

const ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION: i64 = 2;

/// `Schema.encodeSync(Schema.fromJsonString(Schema.Array(Schema.String)))`: the `json_each` list.
fn id_list(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_owned())
}

fn shell_fork_source_ids(rows: &[ShellThreadRow]) -> Vec<String> {
    let mut out = Vec::new();
    for row in rows {
        if let Some(source) = row.forked_from_run_source_thread_id.as_deref()
            && !out.iter().any(|id: &String| id == source)
        {
            out.push(source.to_owned());
        }
    }
    out
}

// reason: each flag is one EXISTS column of `selectShellThreadRows`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone)]
struct ShellThreadRow {
    thread_id: String,
    payload_json: String,
    fork_run_ids_json: Option<String>,
    forked_from_run_source_thread_id: Option<String>,
    latest_run_id: Option<String>,
    latest_run_status: Option<String>,
    latest_run_requested_at: Option<String>,
    latest_run_started_at: Option<String>,
    latest_run_completed_at: Option<String>,
    latest_run_stop_requested: bool,
    latest_run_background_wake: bool,
    active_run_id: Option<String>,
    active_run_status: Option<String>,
    activity_run_status: Option<String>,
    activity_run_started_at: Option<String>,
    last_error: Option<String>,
    terminal_failure_payload_json: Option<String>,
    blocking_run_id: Option<String>,
    blocking_run_requested_at: Option<String>,
    blocking_run_started_at: Option<String>,
    blocking_run_completed_at: Option<String>,
    blocking_run_stop_requested: bool,
    blocking_run_background_wake: bool,
    blocking_failure_payload_json: Option<String>,
    pending_request_payload_json: Option<String>,
    pending_secret_request_payload_json: Option<String>,
    pending_link_request_payload_json: Option<String>,
    latest_user_message_at: Option<String>,
    latest_user_authored_message_at: Option<String>,
    has_actionable_proposed_plan: bool,
}

#[derive(Debug, Clone)]
struct ShellRun {
    ordinal: i64,
    rolled_back_at: Option<String>,
}

/// The presented run of a thread, like `OrchestrationV2LatestRun`.
#[derive(Debug, Clone, Default)]
struct LatestRun {
    id: Option<String>,
    status: String,
    requested_at: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
    stop_requested: bool,
    background_wake: bool,
}

#[derive(Debug, Clone)]
struct PendingTurnItem {
    payload: Value,
    owning_provider_instance_id: Option<String>,
    owed_delivery: bool,
}

struct ShellThreadState {
    thread_id: String,
    thread: Value,
    latest_run: LatestRun,
    active_run_id: Option<String>,
    blocked_on_thread_wait: bool,
    activity_run_started_at: Option<String>,
    activity_run_status: Option<String>,
    last_error: Option<String>,
    last_error_class: Option<String>,
    last_error_code: Option<String>,
    usage_limit_reset_at: Option<Value>,
    pending_runtime_request: Option<Value>,
    latest_user_message_at: Option<String>,
    latest_user_authored_message_at: Option<String>,
    has_actionable_proposed_plan: bool,
    pending_background_tasks: Vec<Value>,
    running_subagent_count: i64,
    provider_instance_history: Vec<Value>,
    goal: Value,
    item_count: i64,
    runless_item_count: i64,
    updated_at: Option<String>,
    runs_by_id: HashMap<String, ShellRun>,
    inherited_run_ids: Option<HashSet<String>>,
    item_counts_by_run_id: HashMap<String, i64>,
}

fn query_shell_thread_rows(
    conn: &rusqlite::Connection,
    sql: &str,
    ids: &[String],
) -> Result<Vec<ShellThreadRow>, SqliteError> {
    let mut stmt = conn.prepare(sql)?;
    let params = if ids.is_empty() {
        rusqlite::params![]
    } else {
        rusqlite::params![id_list(ids)]
    };
    let rows = stmt
        .query_map(params, |row| {
            Ok(ShellThreadRow {
                thread_id: row.get(0)?,
                payload_json: row.get(1)?,
                fork_run_ids_json: row.get(2)?,
                forked_from_run_source_thread_id: row.get(3)?,
                latest_run_id: row.get(5)?,
                latest_run_status: row.get(6)?,
                latest_run_requested_at: row.get(7)?,
                latest_run_started_at: row.get(8)?,
                latest_run_completed_at: row.get(9)?,
                latest_run_stop_requested: row.get::<_, i64>(10)? == 1,
                latest_run_background_wake: row.get::<_, i64>(11)? == 1,
                active_run_id: row.get(12)?,
                active_run_status: row.get(13)?,
                activity_run_status: row.get(14)?,
                activity_run_started_at: row.get(15)?,
                last_error: row.get(16)?,
                terminal_failure_payload_json: row.get(17)?,
                blocking_run_id: row.get(18)?,
                blocking_run_requested_at: row.get(19)?,
                blocking_run_started_at: row.get(20)?,
                blocking_run_completed_at: row.get(21)?,
                blocking_run_stop_requested: row.get::<_, i64>(22)? == 1,
                blocking_run_background_wake: row.get::<_, i64>(23)? == 1,
                blocking_failure_payload_json: row.get(24)?,
                pending_request_payload_json: row.get(25)?,
                pending_secret_request_payload_json: row.get(26)?,
                pending_link_request_payload_json: row.get(27)?,
                latest_user_message_at: row.get(28)?,
                latest_user_authored_message_at: row.get(29)?,
                has_actionable_proposed_plan: row.get::<_, i64>(30)? == 1,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `runMapsByThreadId` plus the per-run item counts of the same fork sources.
type RunMaps = (
    HashMap<String, HashMap<String, ShellRun>>,
    HashMap<String, HashMap<String, i64>>,
);

fn run_maps(conn: &rusqlite::Connection, ids: &[String]) -> Result<RunMaps, SqliteError> {
    let mut runs: HashMap<String, HashMap<String, ShellRun>> = HashMap::new();
    let mut stmt = conn.prepare(SHELL_RUN_ROWS_FOR)?;
    let rows = stmt
        .query_map(rusqlite::params![id_list(ids)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (thread_id, run_id, ordinal, rolled_back_at) in rows {
        runs.entry(thread_id).or_default().insert(
            run_id,
            ShellRun {
                ordinal,
                rolled_back_at,
            },
        );
    }
    let mut counts: HashMap<String, HashMap<String, i64>> = HashMap::new();
    let mut stmt = conn.prepare(SHELL_RUN_ITEM_COUNTS)?;
    let rows = stmt
        .query_map(rusqlite::params![id_list(ids)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (thread_id, run_id, item_count) in rows {
        counts
            .entry(thread_id)
            .or_default()
            .insert(run_id, item_count);
    }
    Ok((runs, counts))
}

fn shell_item_counts(
    conn: &rusqlite::Connection,
    ids: &[String],
) -> Result<HashMap<String, (i64, i64)>, SqliteError> {
    let mut stmt = conn.prepare(SHELL_ITEM_COUNTS)?;
    let rows = stmt
        .query_map(rusqlite::params![id_list(ids)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .map(|(thread_id, item_count, runless)| (thread_id, (item_count, runless)))
        .collect())
}

fn provider_threads_by_thread(
    conn: &rusqlite::Connection,
    thread_ids: &[String],
) -> Result<HashMap<String, Vec<Value>>, SqliteError> {
    let mut stmt = conn.prepare(SHELL_PROVIDER_THREAD_ROWS)?;
    let rows = stmt
        .query_map(rusqlite::params![id_list(thread_ids)], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    for (thread_id, payload_json) in rows {
        let payload = parse_json(&payload_json)?;
        let app_thread_id = payload
            .get("appThreadId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let key = if thread_id.is_empty() {
            app_thread_id
        } else {
            thread_id
        };
        out.entry(key).or_default().push(payload);
    }
    Ok(out)
}

fn pending_turn_items_by_thread(
    conn: &rusqlite::Connection,
    ids: &[String],
    active_run_ids: &[String],
) -> Result<HashMap<String, Vec<PendingTurnItem>>, SqliteError> {
    // An empty active-run list matches no rows, so the third arm is always present.
    let sql = format!("{SHELL_PENDING_TURN_ITEMS}\n{SHELL_PENDING_TURN_ITEMS_ACTIVE}");

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(
            rusqlite::params![id_list(ids), id_list(active_run_ids)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)? == 1,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: HashMap<String, Vec<PendingTurnItem>> = HashMap::new();
    for (thread_id, payload_json, owning_provider_instance_id, owed_delivery) in rows {
        out.entry(thread_id).or_default().push(PendingTurnItem {
            payload: parse_json(&payload_json)?,
            owning_provider_instance_id,
            owed_delivery,
        });
    }
    Ok(out)
}

fn parse_json(raw: &str) -> Result<Value, SqliteError> {
    serde_json::from_str(raw).map_err(|source| SqliteError::InvalidJson {
        column: "payload_json".to_owned(),
        source,
    })
}

fn shell_thread_state(
    row: &ShellThreadRow,
    runs_by_thread: &HashMap<String, HashMap<String, ShellRun>>,
    item_counts_by_run: &HashMap<String, HashMap<String, i64>>,
    shell_item_counts: &HashMap<String, (i64, i64)>,
    provider_threads_by_thread: &HashMap<String, Vec<Value>>,
    pending_items_by_thread: &HashMap<String, Vec<PendingTurnItem>>,
) -> Result<ShellThreadState, SqliteError> {
    let thread = parse_json(&row.payload_json)?;
    let thread_id = row.thread_id.clone();
    let pending_runtime_request = waiting_runtime_request(row)?;
    let (latest_run, terminal_failure) = presented_run(row)?;
    let summary = thread_error_summary(
        terminal_failure
            .as_ref()
            .and_then(|item| item.get("failure"))
            .filter(|failure| failure.is_object()),
        row.last_error.as_deref(),
    );
    let provider_threads = provider_threads_by_thread
        .get(&thread_id)
        .cloned()
        .unwrap_or_default();
    let pending_items: Vec<PendingTurnItem> = pending_items_by_thread
        .get(&thread_id)
        .cloned()
        .unwrap_or_default();
    let active_provider_thread_id = thread.get("activeProviderThreadId").cloned();
    let (pending_background_tasks, running_subagent_count) = background_work(
        row,
        &thread,
        &latest_run,
        &provider_threads,
        &pending_items,
        active_provider_thread_id.as_ref(),
    );
    // `deriveBlockedOnThreadWait` only counts a running active run.
    let blocked_on_thread_wait = blocked_on_thread_wait_for(row, &pending_items);
    let activity_run_status = row
        .activity_run_status
        .as_deref()
        .filter(|status| matches!(*status, "preparing" | "starting" | "running" | "waiting"))
        .map(str::to_owned);
    let updated_at = thread
        .get("updatedAt")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let inherited_run_ids = row.fork_run_ids_json.as_deref().map(|raw| {
        parse_json(raw)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<HashSet<String>>()
            })
            .unwrap_or_default()
    });
    let (item_count, runless_item_count) =
        shell_item_counts.get(&thread_id).copied().unwrap_or((0, 0));
    Ok(ShellThreadState {
        thread_id,
        thread,
        latest_run,
        active_run_id: row.active_run_id.clone(),
        blocked_on_thread_wait,
        activity_run_started_at: row.activity_run_started_at.clone(),
        activity_run_status,
        last_error: summary.0.clone(),
        last_error_class: summary.1.clone(),
        last_error_code: summary.2.clone(),
        usage_limit_reset_at: summary.3.clone(),
        pending_runtime_request,
        latest_user_message_at: row.latest_user_message_at.clone(),
        latest_user_authored_message_at: row.latest_user_authored_message_at.clone(),
        has_actionable_proposed_plan: row.has_actionable_proposed_plan,
        pending_background_tasks,
        running_subagent_count,
        provider_instance_history: provider_instance_history_for_shell(&provider_threads),
        goal: active_provider_goal_for_shell(&provider_threads, active_provider_thread_id.as_ref()),
        item_count,
        runless_item_count,
        updated_at,
        runs_by_id: runs_by_thread
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
        inherited_run_ids,
        item_counts_by_run_id: item_counts_by_run
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
    })
}

/// `pendingRuntimeRequestSummary`, with the newest still-asking waiting card as fallback.
/// `derivePendingBackgroundWork` and `deriveRunningSubagentCount` for one thread.
fn background_work(
    row: &ShellThreadRow,
    thread: &Value,
    latest_run: &LatestRun,
    provider_threads: &[Value],
    pending_items: &[PendingTurnItem],
    active_provider_thread_id: Option<&Value>,
) -> (Vec<Value>, i64) {
    let latest_run_for_background =
        (latest_run.id.is_some() && latest_run.status != "idle").then(|| {
            json!({
                "id": latest_run.id,
                "ordinal": 0,
                "status": latest_run.status,
            })
        });
    let pull_requests = thread_pull_requests_of(thread);
    let pending_background_tasks = derive_pending_background_work(
        latest_run_for_background.as_ref(),
        provider_threads,
        pending_items,
        active_provider_thread_id,
        row.active_run_id.is_some(),
        &pull_requests,
    );
    let non_owed: Vec<PendingTurnItem> = pending_items
        .iter()
        .filter(|item| !item.owed_delivery)
        .cloned()
        .collect();
    let running_subagent_count = derive_running_subagent_count(
        latest_run_for_background.as_ref(),
        provider_threads,
        &non_owed,
        active_provider_thread_id,
    );
    (pending_background_tasks, running_subagent_count)
}

/// `blockedOnThreadWait`: only a `running` active run can wait on another thread.
fn blocked_on_thread_wait_for(row: &ShellThreadRow, pending_items: &[PendingTurnItem]) -> bool {
    row.active_run_status.as_deref() == Some("running")
        && derive_blocked_on_thread_wait(row.active_run_id.as_deref(), pending_items)
}

/// `pendingRuntimeRequestSummary`, with the newest still-asking waiting card as fallback.
fn waiting_runtime_request(row: &ShellThreadRow) -> Result<Option<Value>, SqliteError> {
    let current = match row.pending_request_payload_json.as_deref() {
        Some(raw) => pending_runtime_request_summary(&parse_json(raw)?),
        None => None,
    };
    Ok(waiting_card_fallback(
        current.as_ref(),
        &waiting_cards(row)?,
    ))
}

/// The newest still-asking waiting card, ordered by `updatedAt` descending.
fn waiting_card_fallback(current: Option<&Value>, cards: &[Value]) -> Option<Value> {
    let asks_user = current
        .and_then(|value| value.get("kind"))
        .and_then(Value::as_str)
        == Some("user_input");
    if cards.is_empty() || (current.is_some() && !asks_user) {
        return current.cloned();
    }
    let mut ordered: Vec<&Value> = cards.iter().collect();
    ordered.sort_by(|left, right| {
        epoch_millis_of(right, "updatedAt").cmp(&epoch_millis_of(left, "updatedAt"))
    });
    let summary = secret_request_as_pending_input(ordered.first()?)?;
    let newer = match current {
        None => true,
        Some(current) => {
            epoch_millis_of(&summary, "createdAt") >= epoch_millis_of(current, "createdAt")
        }
    };
    if newer {
        Some(summary)
    } else {
        current.cloned()
    }
}

/// The presented run of a thread, plus the terminal failure item that explains it.
fn presented_run(row: &ShellThreadRow) -> Result<(LatestRun, Option<Value>), SqliteError> {
    let mut latest = LatestRun {
        id: row.latest_run_id.clone(),
        status: shell_status_from_stored_run_status(row.latest_run_status.as_deref()),
        requested_at: row.latest_run_requested_at.clone(),
        started_at: row.latest_run_started_at.clone(),
        completed_at: row.latest_run_completed_at.clone(),
        stop_requested: row.latest_run_stop_requested,
        background_wake: row.latest_run_background_wake,
    };
    let mut terminal_failure = row
        .terminal_failure_payload_json
        .as_deref()
        .map(parse_json)
        .transpose()?;
    if row.blocking_run_id.is_some() && row.blocking_failure_payload_json.is_some() {
        let blocking_failure = row
            .blocking_failure_payload_json
            .as_deref()
            .and_then(|raw| parse_json(raw).ok());
        let blocking_error = blocking_failure
            .as_ref()
            .and_then(|item| item.get("failure"))
            .filter(|failure| failure.is_object());
        let blocks_queue = thread_error_summary(blocking_error, row.last_error.as_deref())
            .1
            .as_deref()
            == Some("usage_limit");
        if blocks_queue {
            if let Some(failure) = blocking_failure {
                terminal_failure = Some(failure);
            }
            latest = LatestRun {
                id: row.blocking_run_id.clone(),
                status: "failed".to_owned(),
                requested_at: row.blocking_run_requested_at.clone(),
                started_at: row.blocking_run_started_at.clone(),
                completed_at: row.blocking_run_completed_at.clone(),
                stop_requested: row.blocking_run_stop_requested,
                background_wake: row.blocking_run_background_wake,
            };
        }
    }
    Ok((latest, terminal_failure))
}

fn thread_error_summary(
    failure: Option<&Value>,
    session_error: Option<&str>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
) {
    let message = failure
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str);
    let current = match session_error {
        Some(session) if message != Some(session) => None,
        _ => failure,
    };
    let last_error = session_error
        .map(str::to_owned)
        .or_else(|| message.map(str::to_owned));
    let class = current
        .and_then(|value| value.get("class"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let code = current
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let reset_at = if class.as_deref() == Some("usage_limit") {
        current
            .and_then(|value| value.get("resetAt"))
            .filter(|value| !value.is_null())
            .cloned()
    } else {
        None
    };
    (last_error, class, code, reset_at)
}

fn pending_runtime_request_summary(request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let kind = request.get("kind")?.clone();
    let created_at = request.get("createdAt")?.clone();
    let response_type = request
        .get("responseCapability")
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str);
    let blocking = response_type != Some("message");
    Some(json!({ "id": id, "kind": kind, "createdAt": created_at, "blocking": blocking }))
}

fn secret_request_as_pending_input(item: &Value) -> Option<Value> {
    let kind = item.get("type").and_then(Value::as_str)?;
    if kind != "secret_request" && kind != "link_request" {
        return None;
    }
    if item.get("nodeId").is_none_or(Value::is_null) {
        return None;
    }
    let created_at = item
        .get("startedAt")
        .filter(|value| !value.is_null())
        .or_else(|| item.get("updatedAt"))?
        .clone();
    Some(json!({
        "id": item.get("id")?.clone(),
        "kind": "user_input",
        "createdAt": created_at,
        "blocking": true,
        "userOnly": true,
    }))
}

fn link_card_still_asks(item: &Value, moved_on_at: Option<&str>) -> bool {
    let card_at = item
        .get("startedAt")
        .filter(|value| !value.is_null())
        .or_else(|| item.get("updatedAt"))
        .and_then(Value::as_str);
    match (moved_on_at, card_at) {
        (Some(moved), Some(card)) => moved <= card,
        _ => true,
    }
}

fn waiting_cards(row: &ShellThreadRow) -> Result<Vec<Value>, SqliteError> {
    let authored = row.latest_user_authored_message_at.as_deref();
    let mut cards = Vec::new();
    for raw in [
        row.pending_secret_request_payload_json.as_deref(),
        row.pending_link_request_payload_json.as_deref(),
    ] {
        let Some(raw) = raw else { continue };
        let item = parse_json(raw)?;
        if item.get("type").and_then(Value::as_str) == Some("link_request")
            && !link_card_still_asks(&item, authored)
        {
            continue;
        }
        cards.push(item);
    }
    Ok(cards)
}

fn shell_status_from_stored_run_status(status: Option<&str>) -> String {
    match status {
        None => "idle".to_owned(),
        Some(
            status @ ("preparing" | "queued" | "starting" | "running" | "waiting" | "completed"
            | "interrupted" | "failed" | "cancelled" | "rolled_back"),
        ) => status.to_owned(),
        Some(_) => "failed".to_owned(),
    }
}

fn provider_instance_history_for_shell(provider_threads: &[Value]) -> Vec<Value> {
    let mut rows: Vec<&Value> = provider_threads
        .iter()
        .filter(|thread| thread.get("ownerNodeId").is_none_or(Value::is_null))
        .collect();
    rows.sort_by(|left, right| {
        text_of(left, "createdAt")
            .cmp(&text_of(right, "createdAt"))
            .then_with(|| text_of(left, "id").cmp(&text_of(right, "id")))
    });
    let mut history: Vec<Value> = Vec::new();
    for thread in rows {
        let instance = thread
            .get("providerInstanceId")
            .cloned()
            .unwrap_or(Value::Null);
        if !history.contains(&instance) {
            history.push(instance);
        }
    }
    history
}

fn active_provider_goal_for_shell(
    provider_threads: &[Value],
    active_provider_thread_id: Option<&Value>,
) -> Value {
    match active_provider_thread_id.and_then(Value::as_str) {
        Some(id) => provider_threads
            .iter()
            .find(|thread| thread.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|thread| thread.get("goal"))
            .cloned()
            .unwrap_or(Value::Null),
        None => Value::Null,
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

const BACKGROUND_TURN_ITEM_TYPES: [&str; 3] = ["command_execution", "dynamic_tool", "subagent"];

const EXECUTION_TURN_ITEM_TYPES: [&str; 7] = [
    "command_execution",
    "dynamic_tool",
    "subagent",
    "file_change",
    "file_search",
    "web_search",
    "compaction",
];

fn item_payload<'a>(item: &'a PendingTurnItem, key: &str) -> Option<&'a Value> {
    item.payload.get(key)
}

fn is_active_status(value: Option<&Value>) -> bool {
    matches!(
        value.and_then(Value::as_str),
        Some("pending" | "running" | "waiting")
    )
}

fn pending_background_turn_items(items: &[PendingTurnItem]) -> Vec<&PendingTurnItem> {
    items
        .iter()
        .filter(|item| {
            BACKGROUND_TURN_ITEM_TYPES.contains(
                &item_payload(item, "type")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ) && is_active_status(item_payload(item, "status"))
        })
        .collect()
}

fn native_task_id(item: &PendingTurnItem) -> String {
    let kind = item_payload(item, "type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let origin = item_payload(item, "origin")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind == "subagent"
        && origin == "app_owned"
        && let Some(subagent_id) = item_payload(item, "subagentId").and_then(Value::as_str)
        && !subagent_id.is_empty()
    {
        return subagent_id.to_owned();
    }
    if let Some(native_id) = item
        .payload
        .get("nativeItemRef")
        .and_then(|value| value.get("nativeId"))
        .and_then(Value::as_str)
        && !native_id.is_empty()
    {
        return native_id.to_owned();
    }
    String::new()
}

fn provider_thread_tasks(
    provider_threads: &[Value],
    active_provider_thread_id: Option<&Value>,
) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for thread in provider_threads {
        let matches = match active_provider_thread_id.and_then(Value::as_str) {
            Some(id) => thread.get("id").and_then(Value::as_str) == Some(id),
            None => true,
        };
        if !matches {
            continue;
        }
        let Some(tasks) = thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for task in tasks {
            let Some(task_id) = task.get("taskId").and_then(Value::as_str) else {
                continue;
            };
            if task_id.is_empty() {
                continue;
            }
            out.push((task_id.to_owned(), task.clone()));
        }
    }
    out
}

fn derive_pending_background_work(
    latest_run: Option<&Value>,
    provider_threads: &[Value],
    turn_items: &[PendingTurnItem],
    active_provider_thread_id: Option<&Value>,
    has_active_run: bool,
    pull_requests: &Value,
) -> Vec<Value> {
    if has_active_run {
        return Vec::new();
    }
    let status = latest_run
        .and_then(|run| run.get("status"))
        .and_then(Value::as_str);
    if latest_run.is_none() || status == Some("rolled_back") {
        return pull_request_watch_tasks(pull_requests);
    }
    if !matches!(
        status,
        Some("cancelled" | "completed" | "failed" | "interrupted" | "waiting")
    ) {
        return Vec::new();
    }
    let mut by_task_id: Vec<(String, Value)> = Vec::new();
    for (task_id, task) in provider_thread_tasks(provider_threads, active_provider_thread_id) {
        if by_task_id.iter().any(|(known, _)| *known == task_id) {
            continue;
        }
        let mut task = task.clone();
        let description = task
            .as_object_mut()
            .and_then(|object| object.remove("description"))
            .and_then(|value| value.as_str().map(str::to_owned))
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty());
        if let Some(description) = description
            && let Some(object) = task.as_object_mut()
        {
            object.insert("description".to_owned(), json!(description));
        }
        by_task_id.push((task_id, task));
    }
    for item in pending_background_turn_items(turn_items) {
        let task_id = native_task_id(item);
        if by_task_id.iter().any(|(known, _)| *known == task_id) {
            continue;
        }
        let task = pending_task_from_turn_item(&task_id, item);
        by_task_id.push((task_id, task));
    }
    for task in pull_request_watch_tasks(pull_requests) {
        let task_id = task
            .get("taskId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        by_task_id.retain(|(known, _)| *known != task_id);
        by_task_id.push((task_id, task));
    }
    let mut child_thread_ids: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (_, task) in by_task_id {
        if task.get("kind").and_then(Value::as_str) == Some("subagent")
            && let Some(child) = task.get("childThreadId").and_then(Value::as_str)
            && !child_thread_ids.insert(child.to_owned())
        {
            continue;
        }
        out.push(task);
    }
    out
}

fn pending_task_from_turn_item(task_id: &str, item: &PendingTurnItem) -> Value {
    let mut object = Map::new();
    object.insert("taskId".to_owned(), json!(task_id));
    if let Some(description) = description_from_turn_item(item) {
        object.insert("description".to_owned(), json!(description));
    }
    let kind = item_payload(item, "type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = match kind {
        "subagent" => "subagent",
        "command_execution" => {
            if item_payload(item, "monitor") == Some(&json!(true)) {
                "monitor"
            } else {
                "command"
            }
        }
        _ => "background_task",
    };
    object.insert("kind".to_owned(), json!(kind));
    if kind == "subagent" {
        if let Some(instance) = &item.owning_provider_instance_id {
            object.insert("providerInstanceId".to_owned(), json!(instance));
        }
        if let Some(child) = item_payload(item, "childThreadId").and_then(Value::as_str) {
            object.insert("childThreadId".to_owned(), json!(child));
        }
    }
    Value::Object(object)
}

fn description_from_turn_item(item: &PendingTurnItem) -> Option<String> {
    if let Some(title) = item_payload(item, "title").and_then(Value::as_str) {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let kind = item_payload(item, "type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "command_execution" => {
            let command = item_payload(item, "input").and_then(Value::as_str)?.trim();
            (!command.is_empty()).then(|| command.to_owned())
        }
        "dynamic_tool" => {
            let tool = item_payload(item, "toolName")
                .and_then(Value::as_str)?
                .trim();
            (!tool.is_empty()).then(|| tool.to_owned())
        }
        "subagent" => {
            let prompt = item_payload(item, "prompt").and_then(Value::as_str)?.trim();
            (!prompt.is_empty()).then(|| prompt.to_owned())
        }
        _ => None,
    }
}

fn derive_running_subagent_count(
    latest_run: Option<&Value>,
    provider_threads: &[Value],
    turn_items: &[PendingTurnItem],
    active_provider_thread_id: Option<&Value>,
) -> i64 {
    if latest_run
        .and_then(|run| run.get("status"))
        .and_then(Value::as_str)
        == Some("rolled_back")
    {
        return 0;
    }
    let mut by_task_id: Vec<(String, Option<String>)> = Vec::new();
    for (task_id, task) in provider_thread_tasks(provider_threads, active_provider_thread_id) {
        if task.get("kind").and_then(Value::as_str) != Some("subagent") {
            continue;
        }
        let child = task
            .get("childThreadId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        merge_task_id(&mut by_task_id, &task_id, child);
    }
    for item in pending_background_turn_items(turn_items) {
        if item_payload(item, "type").and_then(Value::as_str) != Some("subagent") {
            continue;
        }
        let task_id = native_task_id(item);
        let child = item_payload(item, "childThreadId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        merge_task_id(&mut by_task_id, &task_id, child);
    }
    let mut child_thread_ids: HashSet<String> = HashSet::new();
    let mut count = 0;
    for (_, child) in by_task_id {
        if let Some(child) = child
            && !child_thread_ids.insert(child)
        {
            continue;
        }
        count += 1;
    }
    count
}

fn merge_task_id(
    by_task_id: &mut Vec<(String, Option<String>)>,
    task_id: &str,
    child: Option<String>,
) {
    if let Some(existing) = by_task_id.iter_mut().find(|(known, _)| known == task_id) {
        if existing.1.is_none() && child.is_some() {
            existing.1 = child;
        }
    } else {
        by_task_id.push((task_id.to_owned(), child));
    }
}

const PULL_REQUEST_WATCH_TASK_ID: &str = "pull-request-watch:";

fn pull_request_watch_tasks(pull_requests: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(links) = pull_requests.as_array() else {
        return out;
    };
    for link in links {
        let Some(watch) = link.get("watch").filter(|value| !value.is_null()) else {
            continue;
        };
        if link.get("source").and_then(Value::as_str) == Some("stack-dismissed") {
            continue;
        }
        let host = link.get("host").and_then(Value::as_str).unwrap_or_default();
        let repository = link
            .get("repository")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let number = link
            .get("number")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let mut object = Map::new();
        object.insert(
            "taskId".to_owned(),
            json!(format!(
                "{PULL_REQUEST_WATCH_TASK_ID}{host}/{repository}#{number}",
                host = host.to_lowercase(),
                repository = repository.to_lowercase()
            )),
        );
        object.insert(
            "description".to_owned(),
            json!(format!("Watching pull request #{number}")),
        );
        object.insert("kind".to_owned(), json!("monitor"));
        if watch.get("checksPending") == Some(&json!(false)) {
            object.insert("awaited".to_owned(), json!(true));
        }
        out.push(Value::Object(object));
    }
    out
}

fn derive_blocked_on_thread_wait(
    active_run_id: Option<&str>,
    turn_items: &[PendingTurnItem],
) -> bool {
    let Some(active_run_id) = active_run_id else {
        return false;
    };
    let mut has_wait = false;
    for item in turn_items {
        if item_payload(item, "runId").and_then(Value::as_str) != Some(active_run_id) {
            continue;
        }
        let kind = item_payload(item, "type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !EXECUTION_TURN_ITEM_TYPES.contains(&kind) {
            continue;
        }
        if !matches!(
            item_payload(item, "status").and_then(Value::as_str),
            Some("running" | "waiting")
        ) {
            continue;
        }
        if kind == "subagent"
            && item_payload(item, "origin").and_then(Value::as_str) == Some("app_owned")
        {
            continue;
        }
        if kind != "dynamic_tool" {
            return false;
        }
        let tool = item_payload(item, "toolName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_wait = tool.ends_with("t3_thread_wait")
            || (tool.ends_with("delegate_task")
                && item_payload(item, "input")
                    .and_then(|value| value.get("mode"))
                    .and_then(Value::as_str)
                    == Some("wait"));
        if !is_wait {
            return false;
        }
        has_wait = true;
    }
    has_wait
}

fn thread_pull_requests_of(thread: &Value) -> Value {
    if let Some(links) = thread.get("pullRequests") {
        return links.clone();
    }
    match thread
        .get("linkedPullRequest")
        .filter(|value| !value.is_null())
    {
        None => json!([]),
        Some(linked) => json!([linked.clone()]),
    }
}

fn pending_guest_message_count(thread: &Value) -> i64 {
    let messages: Vec<Value> = thread
        .get("guestShare")
        .and_then(|share| share.get("messages"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pending = messages
        .iter()
        .filter(|message| message.get("status").and_then(Value::as_str) == Some("pending"))
        .count();
    i64::try_from(pending).unwrap_or(0)
}

fn visible_item_count(
    thread_id: &str,
    states: &HashMap<String, ShellThreadState>,
    seen: &mut HashSet<String>,
) -> i64 {
    let Some(state) = states.get(thread_id) else {
        return 0;
    };
    let Some(forked) = inherited_run_fork(&state.thread) else {
        return state.item_count;
    };
    if seen.contains(thread_id) {
        return state.item_count;
    }
    let Some(source) = states.get(&forked.thread_id) else {
        return state.item_count;
    };
    let inherited_prefix = if inherited_run_fork(&source.thread).is_some() {
        seen.insert(thread_id.to_owned());
        visible_item_count(&forked.thread_id, states, seen) - source.item_count
    } else {
        0
    };
    inherited_prefix
        // `itemCountThroughRun` reads the source's runs and counts, the child's fork point.
        + item_count_through_run(
            source,
            &forked.run_id,
            &state.thread_created_at(),
            state.inherited_run_ids.as_ref(),
        )
        + 1
        + state.item_count
}

fn item_count_through_run(
    state: &ShellThreadState,
    run_id: &str,
    fork_created_at: &str,
    inherited_run_ids: Option<&HashSet<String>>,
) -> i64 {
    let Some(run) = state.runs_by_id.get(run_id) else {
        return 0;
    };
    let run_ordinal = run.ordinal;
    let v1_import = state.thread.get("historyOrigin").and_then(Value::as_str) == Some("v1_import");
    let mut count = if v1_import {
        state.runless_item_count
    } else {
        0
    };
    for (item_run_id, item_count) in &state.item_counts_by_run_id {
        if let Some(item_run) = state.runs_by_id.get(item_run_id) {
            let rolled_back_before_fork = item_run
                .rolled_back_at
                .as_deref()
                .is_some_and(|rolled| rolled < fork_created_at);
            let counts = match inherited_run_ids {
                Some(ids) => ids.contains(item_run_id),
                None => !rolled_back_before_fork,
            };
            if item_run.ordinal <= run_ordinal && counts {
                count += *item_count;
            }
        }
    }
    count
}

fn inherited_run_fork(thread: &Value) -> Option<ForkSource> {
    let forked = thread.get("forkedFrom")?;
    if forked.get("type").and_then(Value::as_str) != Some("run") {
        return None;
    }
    if thread
        .get("lineage")
        .and_then(|lineage| lineage.get("sideChat"))
        == Some(&json!(true))
    {
        return None;
    }
    Some(ForkSource {
        thread_id: forked.get("threadId").and_then(Value::as_str)?.to_owned(),
        run_id: forked.get("runId").and_then(Value::as_str)?.to_owned(),
    })
}

struct ForkSource {
    thread_id: String,
    run_id: String,
}

impl ShellThreadState {
    fn thread_created_at(&self) -> String {
        self.thread
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }
}

// reason: one insert per schema key, in the order `OrchestrationV2ThreadShell` declares them.
#[allow(clippy::too_many_lines)]
fn shell_from_state(state: &ShellThreadState, visible_item_count: i64) -> Value {
    let thread = &state.thread;
    let latest = &state.latest_run;
    let mut shell = Map::new();
    let mut insert = |key: &str, value: Value| shell.insert(key.to_owned(), value);
    insert(
        "createdBy",
        thread.get("createdBy").cloned().unwrap_or(Value::Null),
    );
    insert(
        "creationSource",
        thread.get("creationSource").cloned().unwrap_or(Value::Null),
    );
    insert("id", json!(state.thread_id));
    insert(
        "projectId",
        thread.get("projectId").cloned().unwrap_or(Value::Null),
    );
    insert("title", thread.get("title").cloned().unwrap_or(Value::Null));
    insert(
        "providerInstanceId",
        thread
            .get("providerInstanceId")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "modelSelection",
        thread.get("modelSelection").cloned().unwrap_or(Value::Null),
    );
    insert(
        "runtimeMode",
        thread.get("runtimeMode").cloned().unwrap_or(Value::Null),
    );
    insert(
        "interactionMode",
        thread
            .get("interactionMode")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "branch",
        thread.get("branch").cloned().unwrap_or(Value::Null),
    );
    insert(
        "worktreePath",
        thread.get("worktreePath").cloned().unwrap_or(Value::Null),
    );
    if let Some(linked) = thread.get("linkedPullRequest") {
        insert("linkedPullRequest", linked.clone());
    }
    insert("pullRequests", thread_pull_requests_of(thread));
    if let Some(linked) = thread.get("branchPullRequest") {
        insert("branchPullRequest", linked.clone());
    }
    if let Some(issues) = thread.get("issues") {
        insert("issues", issues.clone());
    }
    insert(
        "lineage",
        thread.get("lineage").cloned().unwrap_or(Value::Null),
    );
    insert(
        "forkedFrom",
        thread.get("forkedFrom").cloned().unwrap_or(Value::Null),
    );
    insert(
        "activeProviderThreadId",
        thread
            .get("activeProviderThreadId")
            .cloned()
            .unwrap_or(Value::Null),
    );
    for key in [
        "historyOrigin",
        "linkOrigin",
        "delegatedFrom",
        "workflowRun",
        "handoff",
    ] {
        if let Some(value) = thread.get(key) {
            insert(key, value.clone());
        }
    }
    insert(
        "latestRunId",
        latest.id.clone().map_or(Value::Null, Value::String),
    );
    insert(
        "latestRunRequestedAt",
        latest
            .requested_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "latestRunStartedAt",
        latest.started_at.clone().map_or(Value::Null, Value::String),
    );
    insert(
        "latestRunCompletedAt",
        latest
            .completed_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert("latestRunStopRequested", json!(latest.stop_requested));
    insert("latestRunBackgroundWake", json!(latest.background_wake));
    insert(
        "activeRunId",
        state
            .active_run_id
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "activityRunStartedAt",
        state
            .activity_run_started_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "activityRunStatus",
        state
            .activity_run_status
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert("blockedOnThreadWait", json!(state.blocked_on_thread_wait));
    insert("status", json!(latest.status));
    insert(
        "lastError",
        state.last_error.clone().map_or(Value::Null, Value::String),
    );
    insert(
        "lastErrorClass",
        state
            .last_error_class
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "lastErrorCode",
        state
            .last_error_code
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "usageLimitResetAt",
        state.usage_limit_reset_at.clone().unwrap_or(Value::Null),
    );
    insert(
        "pendingRuntimeRequest",
        state.pending_runtime_request.clone().unwrap_or(Value::Null),
    );
    insert(
        "pendingGuestMessageCount",
        json!(pending_guest_message_count(thread)),
    );
    insert("latestVisibleMessage", Value::Null);
    insert(
        "latestUserMessageAt",
        state
            .latest_user_message_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "latestUserAuthoredMessageAt",
        state
            .latest_user_authored_message_at
            .clone()
            .map_or(Value::Null, Value::String),
    );
    insert(
        "hasActionableProposedPlan",
        json!(state.has_actionable_proposed_plan),
    );
    insert(
        "pendingBackgroundTasks",
        json!(state.pending_background_tasks),
    );
    let has_pending_subagent = state
        .pending_background_tasks
        .iter()
        .any(|task| task.get("kind").and_then(Value::as_str) == Some("subagent"));
    if state.running_subagent_count > 0 || has_pending_subagent {
        insert("runningSubagentCount", json!(state.running_subagent_count));
    }
    insert(
        "providerInstanceHistory",
        json!(state.provider_instance_history),
    );
    insert("goal", state.goal.clone());
    insert("itemCount", json!(state.item_count));
    insert("visibleItemCount", json!(visible_item_count));
    insert(
        "createdAt",
        thread.get("createdAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "updatedAt",
        state.updated_at.clone().map_or(Value::Null, Value::String),
    );
    insert(
        "archivedAt",
        thread.get("archivedAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "settledOverride",
        thread
            .get("settledOverride")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "settledAt",
        thread.get("settledAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "unsettledAt",
        thread.get("unsettledAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "snoozedUntil",
        thread.get("snoozedUntil").cloned().unwrap_or(Value::Null),
    );
    insert(
        "snoozedAt",
        thread.get("snoozedAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "limitRecovery",
        thread.get("limitRecovery").cloned().unwrap_or(Value::Null),
    );
    insert(
        "pinnedAt",
        thread.get("pinnedAt").cloned().unwrap_or(Value::Null),
    );
    insert(
        "autoSettleDisabledAt",
        thread
            .get("autoSettleDisabledAt")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "pinOrderKey",
        thread.get("pinOrderKey").cloned().unwrap_or(Value::Null),
    );
    if let Some(key) = thread.get("activeOrderKey") {
        insert("activeOrderKey", key.clone());
    }
    if let Some(tags) = thread
        .get("tags")
        .filter(|tags| tags.as_array().is_some_and(|array| !array.is_empty()))
    {
        insert("tags", tags.clone());
    }
    if let Some(overrides) = thread.get("toolOverrides") {
        insert("toolOverrides", overrides.clone());
    }
    insert(
        "lastVisitedAt",
        thread.get("lastVisitedAt").cloned().unwrap_or(Value::Null),
    );
    insert("opens", thread.get("opens").cloned().unwrap_or(Value::Null));
    insert(
        "titleRegeneration",
        thread
            .get("titleRegeneration")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "lastTitleRegeneration",
        thread
            .get("lastTitleRegeneration")
            .cloned()
            .unwrap_or(Value::Null),
    );
    insert(
        "deletedAt",
        thread.get("deletedAt").cloned().unwrap_or(Value::Null),
    );
    Value::Object(shell)
}
#[cfg(test)]
// reason: tests may unwrap on fixtures the tests build themselves.
mod tests {
    use super::*;

    #[test]
    fn a_status_maps_like_shell_status_from_stored_run_status() {
        assert_eq!(shell_status_from_stored_run_status(None), "idle");
        assert_eq!(
            shell_status_from_stored_run_status(Some("starting")),
            "starting"
        );
        assert_eq!(shell_status_from_stored_run_status(Some("bogus")), "failed");
    }

    #[test]
    fn provider_thread_rows_use_the_thread_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shell_reference.sqlite");
        std::fs::copy(
            t3_parity_harness::golden_path("orchestration/shell_reference.sqlite"),
            &path,
        )
        .unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {SHELL_PROVIDER_THREAD_ROWS}"))
            .unwrap()
            .query_map(
                rusqlite::params![id_list(&["thread-queued".to_owned()])],
                |row| row.get::<_, String>(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|detail| detail
                    .contains("orchestration_v2_projection_provider_threads_thread_idx")),
            "provider thread plan: {plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|detail| detail
                    .starts_with("SCAN orchestration_v2_projection_provider_threads")),
            "provider thread plan: {plan:?}"
        );
    }

    fn thread(
        id: &str,
        project_id: &str,
        relationship: Option<&str>,
        parent_thread_id: Option<&str>,
        status: &str,
    ) -> Value {
        json!({
            "id": id,
            "projectId": project_id,
            "status": status,
            "activityRunStatus": null,
            "pendingRuntimeRequest": null,
            "pendingBackgroundTasks": [],
            "settledOverride": null,
            "settledAt": null,
            "delegatedFrom": null,
            "pinnedAt": null,
            "snoozedUntil": null,
            "lineage": {
                "parentThreadId": parent_thread_id,
                "relationshipToParent": relationship,
                "rootThreadId": parent_thread_id.unwrap_or(id),
                "sideChat": false,
            },
        })
    }

    fn settled(thread: &mut Value, settled_at: &str) {
        thread["settledOverride"] = json!("settled");
        thread["settledAt"] = json!(settled_at);
    }

    fn ids(threads: &[Value]) -> Vec<String> {
        threads
            .iter()
            .map(|thread| thread["id"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn an_idle_subagent_child_is_dropped_but_a_live_or_parenting_one_stays() {
        let idle_child = thread(
            "child-idle",
            "p",
            Some("subagent"),
            Some("parent"),
            "completed",
        );
        let live_child = thread(
            "child-live",
            "p",
            Some("subagent"),
            Some("parent"),
            "running",
        );
        let idle_parent = thread(
            "child-parent",
            "p",
            Some("subagent"),
            Some("parent"),
            "completed",
        );
        let nested_child = thread(
            "child-nested",
            "p",
            Some("subagent"),
            Some("child-parent"),
            "completed",
        );
        let threads = vec![
            thread("parent", "p", None, None, "completed"),
            idle_child,
            live_child,
            idle_parent,
            nested_child,
        ];
        let kept = omit_idle_subagent_shells(&threads, &shell_trim_facts(&threads));
        assert_eq!(
            ids(&kept),
            ["parent", "child-live", "child-parent"],
            "an idle child with no children of its own was kept"
        );
    }

    #[test]
    fn older_settled_threads_are_counted_per_project_and_kept_when_pinned() {
        let mut threads = Vec::new();
        for index in 0..27 {
            let project = if index % 2 == 0 { "alpha" } else { "beta" };
            let mut thread = thread(
                &format!("thread-{index:02}"),
                project,
                None,
                None,
                "completed",
            );
            settled(&mut thread, &format!("2025-01-01T00:{index:02}:00.000Z"));
            threads.push(thread);
        }
        let now_ms = iso_to_epoch_millis("2025-01-01T01:00:00.000Z");
        let (kept, older_settled) =
            omit_older_settled_shells(&threads, 127, now_ms, &shell_trim_facts(&threads));
        assert_eq!(
            ids(&kept).len(),
            25,
            "the two oldest settled threads were kept"
        );
        assert!(!ids(&kept).contains(&"thread-00".to_owned()));
        assert!(!ids(&kept).contains(&"thread-01".to_owned()));
        assert_eq!(
            older_settled,
            json!({
                "before": "2025-01-01T00:02:00.000Z",
                "asOfSequence": 127,
                "counts": [{ "projectId": "alpha", "count": 1 }, { "projectId": "beta", "count": 1 }],
            }),
            "olderSettled"
        );

        let mut pinned = Vec::new();
        for (index, thread) in threads.iter().enumerate() {
            let mut thread = thread.clone();
            if index < 2 {
                thread["pinnedAt"] = json!("2025-01-01T00:00:00.000Z");
            }
            if index == 2 {
                thread["snoozedUntil"] = json!("2025-06-01T00:00:00.000Z");
            }
            pinned.push(thread);
        }
        let (kept, older_settled) =
            omit_older_settled_shells(&pinned, 127, now_ms, &shell_trim_facts(&pinned));
        assert_eq!(
            ids(&kept).len(),
            27,
            "a pinned or snoozed old thread was dropped"
        );
        assert_eq!(
            older_settled["counts"],
            json!([{ "projectId": "alpha", "count": 1 }, { "projectId": "beta", "count": 1 }]),
            "counts name every older settled thread, sent or not"
        );
    }

    fn state(
        thread_id: &str,
        item_count: i64,
        runless_item_count: i64,
        runs: &[(&str, i64, Option<&str>)],
        item_counts: &[(&str, i64)],
        inherited_run_ids: Option<Vec<&str>>,
        thread: Value,
    ) -> ShellThreadState {
        ShellThreadState {
            thread_id: thread_id.to_owned(),
            thread,
            latest_run: LatestRun::default(),
            active_run_id: None,
            blocked_on_thread_wait: false,
            activity_run_started_at: None,
            activity_run_status: None,
            last_error: None,
            last_error_class: None,
            last_error_code: None,
            usage_limit_reset_at: None,
            pending_runtime_request: None,
            latest_user_message_at: None,
            latest_user_authored_message_at: None,
            has_actionable_proposed_plan: false,
            pending_background_tasks: Vec::new(),
            running_subagent_count: 0,
            provider_instance_history: Vec::new(),
            goal: Value::Null,
            item_count,
            runless_item_count,
            updated_at: None,
            runs_by_id: runs
                .iter()
                .map(|(run_id, ordinal, rolled_back_at)| {
                    (
                        (*run_id).to_owned(),
                        ShellRun {
                            ordinal: *ordinal,
                            rolled_back_at: rolled_back_at.map(str::to_owned),
                        },
                    )
                })
                .collect(),
            inherited_run_ids: inherited_run_ids.map(|ids| {
                ids.into_iter()
                    .map(str::to_owned)
                    .collect::<HashSet<String>>()
            }),
            item_counts_by_run_id: item_counts
                .iter()
                .map(|(run_id, count)| ((*run_id).to_owned(), *count))
                .collect(),
        }
    }

    #[test]
    fn a_fork_child_inherits_the_source_items_through_the_fork_run() {
        let source = state(
            "parent",
            0,
            0,
            &[
                ("run:parent:ordinal:1", 1, None),
                ("run:parent:ordinal:2", 2, Some("2025-01-01T00:00:00.000Z")),
            ],
            &[("run:parent:ordinal:1", 5), ("run:parent:ordinal:2", 3)],
            None,
            json!({ "createdAt": "2024-01-01T00:00:00.000Z" }),
        );
        let child = state(
            "child",
            2,
            0,
            &[],
            &[],
            None,
            json!({
                "createdAt": "2026-01-01T00:00:00.000Z",
                "forkedFrom": { "type": "run", "threadId": "parent", "runId": "run:parent:ordinal:2" },
            }),
        );
        let mut states = HashMap::new();
        states.insert("parent".to_owned(), source);
        states.insert("child".to_owned(), child);
        assert_eq!(
            visible_item_count("child", &states, &mut HashSet::new()),
            8,
            "the rolled-back source run is not inherited"
        );

        let named = state(
            "child",
            2,
            0,
            &[],
            &[],
            Some(vec!["run:parent:ordinal:1"]),
            json!({
                "createdAt": "2026-01-01T00:00:00.000Z",
                "forkedFrom": { "type": "run", "threadId": "parent", "runId": "run:parent:ordinal:2" },
            }),
        );
        states.insert("child".to_owned(), named);
        assert_eq!(
            visible_item_count("child", &states, &mut HashSet::new()),
            8,
            "a source run outside fork_run_ids_json is not counted"
        );
    }

    fn row(active_run_status: Option<&str>) -> ShellThreadRow {
        ShellThreadRow {
            thread_id: "thread".to_owned(),
            payload_json: "{}".to_owned(),
            fork_run_ids_json: None,
            forked_from_run_source_thread_id: None,
            latest_run_id: None,
            latest_run_status: None,
            latest_run_requested_at: None,
            latest_run_started_at: None,
            latest_run_completed_at: None,
            latest_run_stop_requested: false,
            latest_run_background_wake: false,
            active_run_id: Some("run:thread:ordinal:1".to_owned()),
            active_run_status: active_run_status.map(str::to_owned),
            activity_run_status: None,
            activity_run_started_at: None,
            last_error: None,
            terminal_failure_payload_json: None,
            blocking_run_id: None,
            blocking_run_requested_at: None,
            blocking_run_started_at: None,
            blocking_run_completed_at: None,
            blocking_run_stop_requested: false,
            blocking_run_background_wake: false,
            blocking_failure_payload_json: None,
            pending_request_payload_json: None,
            pending_secret_request_payload_json: None,
            pending_link_request_payload_json: None,
            latest_user_message_at: None,
            latest_user_authored_message_at: None,
            has_actionable_proposed_plan: false,
        }
    }

    fn wait_item(run_id: &str) -> PendingTurnItem {
        PendingTurnItem {
            payload: json!({
                "runId": run_id,
                "type": "dynamic_tool",
                "status": "waiting",
                "toolName": "t3_thread_wait",
            }),
            owning_provider_instance_id: None,
            owed_delivery: false,
        }
    }

    #[test]
    fn a_preparing_active_run_does_not_block_on_thread_wait() {
        let item = wait_item("run:thread:ordinal:1");
        assert!(
            blocked_on_thread_wait_for(&row(Some("running")), std::slice::from_ref(&item)),
            "a running active run blocks"
        );
        assert!(
            !blocked_on_thread_wait_for(&row(Some("preparing")), &[item]),
            "a preparing active run does not block"
        );
    }

    #[test]
    fn the_newest_waiting_card_wins_even_when_it_was_created_first() {
        let cards = [
            json!({
                "type": "secret_request",
                "id": "item:older",
                "nodeId": "node:1",
                "startedAt": "2026-01-01T00:00:10.000Z",
                "updatedAt": "2026-01-01T00:05:00.000Z",
            }),
            json!({
                "type": "secret_request",
                "id": "item:newer",
                "nodeId": "node:2",
                "startedAt": "2026-01-01T00:00:20.000Z",
                "updatedAt": "2026-01-01T00:01:00.000Z",
            }),
        ];
        assert_eq!(
            waiting_card_fallback(None, &cards),
            Some(json!({
                "id": "item:older",
                "kind": "user_input",
                "createdAt": "2026-01-01T00:00:10.000Z",
                "blocking": true,
                "userOnly": true,
            })),
            "the card updated last is the one shown"
        );
        let current = json!({ "id": "request:later", "kind": "user_input", "createdAt": "2026-01-01T00:09:00.000Z" });
        assert_eq!(
            waiting_card_fallback(Some(&current), &cards),
            Some(current),
            "a newer user_input request wins over the card"
        );
    }

    #[test]
    fn iso_instants_round_trip_through_epoch_millis() {
        assert_eq!(iso_to_epoch_millis("1970-01-01T00:00:00.000Z"), 0);
        assert_eq!(
            iso_to_epoch_millis("2026-01-01T00:04:30.000Z"),
            1_767_225_870_000
        );
        assert_eq!(
            format_iso_millis(1_767_225_870_000),
            "2026-01-01T00:04:30.000Z"
        );
        assert_eq!(parse_iso_millis("2026-01-01"), None);
        assert_eq!(parse_iso_millis("not a date"), None);
    }
}
