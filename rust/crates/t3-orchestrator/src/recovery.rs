//! Startup crash recovery for leases and runs a stopped server left behind (lane F2-06).

use std::fmt::Write as _;

use rusqlite::Connection;

/// Effect types that die with their server process (`PROCESS_BOUND_EFFECT_TYPES`).
pub const PROCESS_BOUND_EFFECT_TYPES: [&str; 7] = [
    "provider-session.apply-model-selection",
    "provider-session.apply-thread-title",
    "provider-turn.start",
    "provider-turn.interrupt",
    "provider-turn.steer",
    "provider-turn.restart",
    "runtime-request.respond",
];

/// Effect types a new process may replay (`REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS`).
pub const REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS: [&str; 11] = [
    "provider-runtime.continue",
    "provider-session.detach",
    "provider-thread.rollback",
    "checkpoint.capture",
    "scheduled-tasks.cleanup",
    "terminal.cleanup",
    "preview.cleanup",
    "attachment.cleanup",
    "thread-content.purge",
    "thread-title.generate",
    "delegated-tasks.stop",
];

/// What `reconcileAfterProcessLoss` settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ReconcileOutcome {
    /// Rows requeued for replay.
    pub requeued: i64,
    /// Rows cancelled as process-bound.
    pub cancelled: i64,
}

/// Recovery-query failures.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    /// A statement failed inside SQLite.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// A project filter could not be encoded as JSON.
    #[error("the project filter cannot be encoded: {0}")]
    Json(#[from] serde_json::Error),
}

/// `EffectOutbox.reconcileAfterProcessLoss`: cancel process-bound unsettled effects, then
/// requeue replay-safe running ones. Terminalizing provider runs and sessions needs provider
/// adapters (Phase 3) and is deliberately left out.
pub fn reconcile_after_process_loss(
    conn: &Connection,
    now: &str,
) -> Result<ReconcileOutcome, RecoveryError> {
    let cancelled = update_effect_types(
        conn,
        now,
        "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'cancelled',
           lease_owner = NULL,
           completed_at = ?1,
           updated_at = ?1,
           last_error = 'Cancelled because the server process ended before the effect completed.'
         WHERE status IN ('pending', 'running')
           AND effect_type IN (",
        &PROCESS_BOUND_EFFECT_TYPES,
    )?;
    let requeued = update_effect_types(
        conn,
        now,
        "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'pending',
           lease_owner = NULL,
           available_at = ?1,
           updated_at = ?1,
           last_error = 'Requeued after the previous server process ended.'
         WHERE status = 'running'
           AND effect_type IN (",
        &REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS,
    )?;
    Ok(ReconcileOutcome {
        requeued,
        cancelled,
    })
}

/// Runs one `UPDATE ... AND effect_type IN (...) RETURNING effect_id` and counts the rows.
fn update_effect_types(
    conn: &Connection,
    now: &str,
    prefix: &str,
    effect_types: &[&str],
) -> Result<i64, RecoveryError> {
    let mut sql = String::from(prefix);
    for index in 0..effect_types.len() {
        if index > 0 {
            sql.push_str(", ");
        }
        let _ = write!(sql, "?{}", index + 2);
    }
    sql.push_str(") RETURNING effect_id");
    let mut params: Vec<rusqlite::types::Value> =
        vec![rusqlite::types::Value::Text(now.to_owned())];
    params.extend(
        effect_types
            .iter()
            .map(|t| rusqlite::types::Value::Text((*t).to_owned())),
    );
    let changed = conn
        .prepare(&sql)?
        .query_map(rusqlite::params_from_iter(params), |row| {
            row.get::<_, String>(0)
        })?
        .count();
    Ok(i64::try_from(changed).unwrap_or(i64::MAX))
}

/// The process-loss branch of `ProjectionStore.getRecoveryThreadIds("runtime")`: the thread ids
/// a process-loss pass must reconcile. `include`/`exclude` filter by project id, like the TS
/// `projects` option.
pub fn recovery_thread_ids(
    conn: &Connection,
    include_project_ids: Option<&[String]>,
    exclude_project_ids: Option<&[String]>,
) -> Result<Vec<String>, RecoveryError> {
    let candidates = RUNTIME_RECOVERY_CANDIDATES;
    let mut sql = String::from(
        "SELECT thread_id FROM orchestration_v2_projection_threads\n         WHERE deleted_at IS NULL\n         AND thread_id IN (",
    );
    sql.push_str(candidates);
    sql.push_str(")\n");
    let include_json = match include_project_ids {
        Some(ids) => Some(serde_json::to_string(ids)?),
        None => None,
    };
    let exclude_json = match exclude_project_ids {
        Some(ids) => Some(serde_json::to_string(ids)?),
        None => None,
    };
    let mut params: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(json) = &include_json {
        sql.push_str("AND project_id IN (SELECT value FROM json_each(?))\n");
        params.push(rusqlite::types::Value::Text(json.clone()));
    }
    if let Some(json) = &exclude_json {
        sql.push_str("AND project_id NOT IN (SELECT value FROM json_each(?))\n");
        params.push(rusqlite::types::Value::Text(json.clone()));
    }
    sql.push_str("ORDER BY updated_at ASC, thread_id ASC");
    conn.prepare(&sql)?
        .query_map(rusqlite::params_from_iter(params), |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(RecoveryError::Sqlite)
}

// The `runtime` candidate query verbatim, minus the `INDEXED BY` hint on the CROSS JOIN arm:
// SQLite rejects a forced partial index that the join condition cannot use ("no query solution").
const RUNTIME_RECOVERY_CANDIDATES: &str = r"
                WITH pending_provider_threads AS MATERIALIZED (
                  SELECT provider_thread_id, thread_id, owner_node_id
                  FROM orchestration_v2_projection_provider_threads
                  WHERE status = 'active'
                    OR CASE WHEN json_valid(payload_json)
                      THEN json_array_length(payload_json, '$.pendingBackgroundTasks') > 0
                      ELSE 0 END
                )
                SELECT thread_id FROM orchestration_v2_projection_runs
                WHERE status IN ('preparing', 'starting', 'running', 'waiting')
                UNION
                -- A held queue already went through recovery; rereading it on
                -- every boot costs a projection read per held thread.
                SELECT thread_id FROM orchestration_v2_projection_runs
                WHERE status = 'queued'
                  AND CASE WHEN json_valid(payload_json)
                    THEN json_extract(payload_json, '$.queueHeld') IS NOT 1
                    ELSE 1 END
                UNION
                SELECT thread_id FROM orchestration_v2_projection_runtime_requests
                WHERE status = 'pending'
                UNION
                -- One bound thread stops a session; the other arms select the
                -- bound threads with work, so idle threads on a shared session stay out.
                SELECT (
                  SELECT bindings.thread_id
                  FROM orchestration_v2_projection_provider_session_bindings AS bindings
                  JOIN orchestration_v2_projection_threads AS threads
                    ON threads.thread_id = bindings.thread_id
                  WHERE bindings.provider_session_id = sessions.provider_session_id
                    AND threads.deleted_at IS NULL
                  ORDER BY bindings.thread_id LIMIT 1
                )
                FROM orchestration_v2_projection_provider_sessions AS sessions
                WHERE sessions.status NOT IN ('stopped', 'error')
                  OR (sessions.status = 'error' AND CASE WHEN json_valid(sessions.payload_json)
                    THEN json_array_length(sessions.payload_json, '$.extensionStatuses') > 0
                    ELSE 0 END)
                UNION
                -- A detach drops the binding but keeps the session's status.
                SELECT sessions.thread_id
                FROM orchestration_v2_projection_provider_sessions AS sessions
                WHERE sessions.status NOT IN ('stopped', 'error')
                  AND sessions.thread_id IS NOT NULL
                  AND NOT EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_provider_session_bindings AS bindings
                    WHERE bindings.provider_session_id = sessions.provider_session_id
                  )
                UNION
                SELECT thread_id FROM pending_provider_threads
                UNION
                SELECT nodes.thread_id FROM pending_provider_threads
                CROSS JOIN orchestration_v2_projection_nodes AS nodes
                  ON nodes.node_id = pending_provider_threads.owner_node_id
                UNION
                SELECT subagents.thread_id FROM pending_provider_threads
                CROSS JOIN orchestration_v2_projection_subagents AS subagents
                  ON subagents.provider_thread_id = pending_provider_threads.provider_thread_id
                -- A delegated task's provider thread belongs to its child thread.
                WHERE subagents.origin = 'provider_native'
                UNION
                SELECT subagents.child_thread_id FROM orchestration_v2_projection_subagents AS subagents
                WHERE subagents.child_thread_id IS NOT NULL
                  AND EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_nodes AS node
                      INDEXED BY orchestration_v2_projection_nodes_live_idx
                    WHERE node.thread_id = subagents.child_thread_id
                      AND node.status IN ('pending', 'starting', 'running', 'waiting')
                      AND node.run_id IS NULL
                      AND node.kind = 'root_turn'
                  )
                UNION
                -- No native subagent outlives the provider process that ran it.
                SELECT thread_id FROM orchestration_v2_projection_subagents
                WHERE origin = 'provider_native'
                  AND status IN ('pending', 'running', 'waiting')
                UNION
                SELECT item.thread_id FROM orchestration_v2_projection_turn_items AS item
                WHERE NOT EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_runs AS run
                    WHERE run.run_id = item.run_id AND run.status = 'rolled_back'
                  )
                  AND type IN ('command_execution', 'dynamic_tool', 'subagent')
                  AND status IN ('pending', 'running', 'waiting')
                UNION
                SELECT thread_id FROM orchestration_v2_effect_outbox
                WHERE status IN ('pending', 'running')
";

#[cfg(test)]
mod tests {
    use super::*;

    fn migrated_database() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        t3_sqlite::migrations::run_all(&mut conn).unwrap();
        conn
    }

    fn seed_thread(conn: &Connection, thread_id: &str, project_id: &str) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (
                thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
                created_at, updated_at, payload_json
              ) VALUES (?1, ?2, 'seed', 'claude', 'provider', 'interactive',
                '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{}')",
            rusqlite::params![thread_id, project_id],
        )
        .unwrap();
    }

    fn seed_run(conn: &Connection, run_id: &str, thread_id: &str, ordinal: i64, status: &str) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (
                run_id, thread_id, ordinal, provider, status, requested_at, payload_json
              ) VALUES (?1, ?2, ?3, 'claude', ?4, '2026-01-01T00:00:00.000Z', '{}')",
            rusqlite::params![run_id, thread_id, ordinal, status],
        )
        .unwrap();
    }

    fn seed_session(conn: &Connection, session_id: &str, thread_id: Option<&str>, status: &str) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_sessions (
                provider_session_id, thread_id, provider, status, updated_at, payload_json
              ) VALUES (?1, ?2, 'claude', ?3, '2026-01-01T00:00:00.000Z', '{}')",
            rusqlite::params![session_id, thread_id, status],
        )
        .unwrap();
    }

    #[test]
    fn recovery_thread_ids_lists_threads_a_process_loss_pass_must_reconcile() {
        let conn = migrated_database();
        seed_thread(&conn, "thread-starting", "project-a");
        seed_thread(&conn, "thread-running", "project-a");
        seed_thread(&conn, "thread-session", "project-b");
        seed_thread(&conn, "thread-unbound-session", "project-b");
        seed_thread(&conn, "thread-deleted", "project-a");
        seed_thread(&conn, "thread-queued", "project-a");
        seed_run(&conn, "run-starting", "thread-starting", 1, "starting");
        seed_run(&conn, "run-running", "thread-running", 1, "running");
        seed_run(&conn, "run-queued", "thread-queued", 1, "queued");
        seed_session(&conn, "session-bound", Some("thread-session"), "active");
        seed_session(
            &conn,
            "session-unbound",
            Some("thread-unbound-session"),
            "active",
        );
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_session_bindings (
                provider_session_id, thread_id
              ) VALUES ('session-bound', 'thread-session')",
            (),
        )
        .unwrap();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-01-01T00:00:00.000Z'
             WHERE thread_id = 'thread-deleted'",
            (),
        )
        .unwrap();

        let ids = recovery_thread_ids(&conn, None, None).unwrap();
        assert_eq!(
            ids,
            vec![
                "thread-queued",
                "thread-running",
                "thread-session",
                "thread-starting",
                "thread-unbound-session",
            ]
        );

        let project_b = recovery_thread_ids(&conn, Some(&["project-b".to_owned()]), None).unwrap();
        assert_eq!(project_b, vec!["thread-session", "thread-unbound-session"]);

        let without_b = recovery_thread_ids(&conn, None, Some(&["project-b".to_owned()])).unwrap();
        assert!(!without_b.contains(&"thread-session".to_owned()));
        assert!(without_b.contains(&"thread-starting".to_owned()));
    }

    #[test]
    fn reconcile_cancels_process_bound_and_requeues_replay_safe_effects() {
        let conn = migrated_database();
        crate::effect_worker::enqueue(
            &conn,
            "2026-01-01T00:00:00.000Z",
            &[crate::effect_worker::PendingEffect {
                id: "effect-turn-start".to_owned(),
                command_id: "cmd:1".to_owned(),
                thread_id: "thread-a".to_owned(),
                request: serde_json::json!({ "type": "provider-turn.start", "runId": "run-a" }),
                available_at: None,
            }],
        )
        .unwrap();
        crate::effect_worker::claim_next(
            &conn,
            "2026-01-01T00:00:00.000Z",
            &crate::effect_worker::ClaimOptions {
                worker_id: "worker-1".to_owned(),
                exclude_restart_continuations: false,
                max_running_title_generations: None,
            },
        )
        .unwrap();
        let outcome = reconcile_after_process_loss(&conn, "2026-01-01T00:00:01.000Z").unwrap();
        assert_eq!(
            outcome,
            ReconcileOutcome {
                requeued: 0,
                cancelled: 1
            }
        );
        let effect = crate::effect_worker::get(&conn, "effect-turn-start")
            .unwrap()
            .unwrap();
        assert_eq!(effect.status, "cancelled");
        assert_eq!(
            effect.last_error.as_deref(),
            Some("Cancelled because the server process ended before the effect completed.")
        );
    }
}
