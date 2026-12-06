//! Reads over `orchestration_v2_projection_threads` (Wave 1B lane F1-08).

use serde_json::{Map, Value};

use crate::error::SqliteError;

/// One `orchestration_v2_projection_threads` row, column names as `serde_json` keys.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThreadRow {
    /// `thread_id`.
    pub thread_id: String,
    /// `project_id`.
    pub project_id: String,
    /// `title`.
    pub title: String,
    /// `default_provider`.
    pub default_provider: String,
    /// `runtime_mode`.
    pub runtime_mode: String,
    /// `interaction_mode`.
    pub interaction_mode: String,
    /// `active_provider_thread_id`.
    pub active_provider_thread_id: Option<String>,
    /// `created_at`.
    pub created_at: String,
    /// `updated_at`.
    pub updated_at: String,
    /// `archived_at`.
    pub archived_at: Option<String>,
    /// `deleted_at`.
    pub deleted_at: Option<String>,
    /// `payload_json`.
    pub payload_json: String,
    /// `provider_instance_id`.
    pub provider_instance_id: Option<String>,
    /// `fork_run_ids_json`.
    pub fork_run_ids_json: Option<String>,
}

/// One thread of a shell snapshot: its identity plus the decoded `payload_json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShellThreadEntry {
    /// `thread_id`.
    pub thread_id: String,
    /// `project_id`.
    pub project_id: String,
    /// The decoded `payload_json` object.
    pub payload: Map<String, Value>,
}

/// The threads of `ProjectionStore.getShellSnapshot()`, split like `decodeShellSnapshot`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ShellThreadIndex {
    /// `MAX(sequence)` of the V2 thread aggregate, 0 when there is no event.
    pub snapshot_sequence: i64,
    /// Live threads, in the snapshot's row order.
    pub threads: Vec<ShellThreadEntry>,
    /// Archived threads, in the snapshot's row order.
    pub archived_threads: Vec<ShellThreadEntry>,
}

/// Every `orchestration_v2_projection_threads` row, ordered by `thread_id`.
pub fn list_thread_rows(conn: &rusqlite::Connection) -> Result<Vec<ThreadRow>, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT thread_id, project_id, title, default_provider, runtime_mode, \
         interaction_mode, active_provider_thread_id, created_at, updated_at, archived_at, \
         deleted_at, payload_json, provider_instance_id, fork_run_ids_json \
         FROM orchestration_v2_projection_threads ORDER BY thread_id",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ThreadRow {
                thread_id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                default_provider: row.get(3)?,
                runtime_mode: row.get(4)?,
                interaction_mode: row.get(5)?,
                active_provider_thread_id: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                archived_at: row.get(9)?,
                deleted_at: row.get(10)?,
                payload_json: row.get(11)?,
                provider_instance_id: row.get(12)?,
                fork_run_ids_json: row.get(13)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The shell snapshot's thread rows: live threads, ordered like `selectShellThreadRows`.
pub fn read_shell_thread_index(
    conn: &rusqlite::Connection,
) -> Result<ShellThreadIndex, SqliteError> {
    // Both SELECTs must share one snapshot, so an autocommit connection gets a read transaction;
    // a connection already inside a transaction keeps using its existing one.
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let snapshot_sequence: Option<i64> = conn.query_row(
        "SELECT MAX(sequence) FROM orchestration_events \
         WHERE application_event_version = 2 AND aggregate_kind = 'thread'",
        [],
        |row| row.get(0),
    )?;
    let index = collect_shell_thread_index(conn, snapshot_sequence.unwrap_or(0))?;
    if let Some(transaction) = transaction {
        transaction.commit()?;
    }
    Ok(index)
}

fn collect_shell_thread_index(
    conn: &rusqlite::Connection,
    snapshot_sequence: i64,
) -> Result<ShellThreadIndex, SqliteError> {
    let mut stmt = conn.prepare(
        "SELECT t.thread_id, t.project_id, t.payload_json \
         FROM orchestration_v2_projection_threads t \
         WHERE t.deleted_at IS NULL \
         ORDER BY t.updated_at ASC, t.thread_id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut index = ShellThreadIndex {
        snapshot_sequence,
        threads: Vec::new(),
        archived_threads: Vec::new(),
    };
    for (thread_id, project_id, payload_json) in rows {
        let payload: Map<String, Value> =
            serde_json::from_str(&payload_json).map_err(|source| SqliteError::InvalidJson {
                column: "payload_json".to_string(),
                source,
            })?;
        let entry = ShellThreadEntry {
            thread_id,
            project_id,
            payload,
        };
        let archived = !matches!(entry.payload.get("archivedAt"), None | Some(Value::Null));
        if archived {
            index.archived_threads.push(entry);
        } else {
            index.threads.push(entry);
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::read_shell_thread_index;

    fn seed(conn: &rusqlite::Connection) {
        conn.execute_batch(
            "CREATE TABLE orchestration_events (
                sequence INTEGER PRIMARY KEY,
                event_id TEXT NOT NULL,
                aggregate_kind TEXT NOT NULL,
                stream_id TEXT NOT NULL,
                stream_version INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                occurred_at TEXT NOT NULL,
                actor_kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                metadata_json TEXT NOT NULL,
                application_event_version INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE orchestration_v2_projection_threads (
                thread_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT,
                deleted_at TEXT,
                payload_json TEXT NOT NULL
             );
             INSERT INTO orchestration_events (sequence, event_id, aggregate_kind, stream_id, stream_version, \
                event_type, occurred_at, actor_kind, payload_json, metadata_json, application_event_version) \
                VALUES (7, 'e-7', 'thread', 'thread-live', 1, 'thread.created', \
                '2026-01-01T00:00:00.000Z', 'user', '{}', '{}', 2);
             INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, created_at, updated_at, payload_json) \
                VALUES ('thread-live', 'project-alpha', '2026-01-01T00:00:00.000Z', \
                '2026-01-01T00:00:00.000Z', '{\"id\":\"thread-live\"}');
             INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, created_at, updated_at, archived_at, payload_json) \
                VALUES ('thread-old', 'project-alpha', '2026-01-01T00:00:00.000Z', \
                '2026-01-02T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '{\"id\":\"thread-old\",\"archivedAt\":\"2026-01-03T00:00:00.000Z\"}');",
        )
        .unwrap();
    }

    #[test]
    fn an_autocommit_connection_reads_the_index() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        seed(&conn);
        let index = read_shell_thread_index(&conn).unwrap();
        assert_eq!(
            index.snapshot_sequence, 7,
            "case autocommit snapshot_sequence"
        );
        assert_eq!(index.threads.len(), 1, "case autocommit live threads");
        assert_eq!(
            index.archived_threads.len(),
            1,
            "case autocommit archived threads"
        );
        assert!(
            !index.threads[0].payload.is_empty(),
            "case autocommit payload"
        );
    }

    #[test]
    fn the_index_reads_inside_an_open_transaction() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        seed(&conn);
        let transaction = conn.unchecked_transaction().unwrap();
        let index = read_shell_thread_index(&conn).unwrap();
        assert_eq!(
            index.snapshot_sequence, 7,
            "case in-transaction snapshot_sequence"
        );
        assert_eq!(index.threads.len(), 1, "case in-transaction live threads");
        assert_eq!(
            index.archived_threads.len(),
            1,
            "case in-transaction archived threads"
        );
        transaction.commit().unwrap();
        assert_eq!(
            read_shell_thread_index(&conn).unwrap().threads.len(),
            1,
            "case in-transaction still readable after commit"
        );
    }
}
