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
    let snapshot_sequence: Option<i64> = conn.query_row(
        "SELECT MAX(sequence) FROM orchestration_events \
         WHERE application_event_version = 2 AND aggregate_kind = 'thread'",
        [],
        |row| row.get(0),
    )?;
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
        snapshot_sequence: snapshot_sequence.unwrap_or(0),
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
