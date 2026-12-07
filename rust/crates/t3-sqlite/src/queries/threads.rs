//! Reads over `orchestration_v2_projection_threads` (Wave 1B lane F1-08).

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

#[cfg(test)]
mod tests {
    use super::list_thread_rows;

    #[test]
    fn thread_rows_list_every_thread() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        seed(&conn);
        let rows = list_thread_rows(&conn).unwrap();
        assert_eq!(rows.len(), 2, "case both threads are listed");
        assert_eq!(
            rows[0].thread_id, "thread-live",
            "case ordered by thread_id"
        );
        assert_eq!(
            rows[1].archived_at.as_deref(),
            Some("2026-01-03T00:00:00.000Z")
        );
    }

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
                title TEXT NOT NULL DEFAULT '',
                default_provider TEXT NOT NULL DEFAULT 'none',
                runtime_mode TEXT NOT NULL DEFAULT 'full-access',
                interaction_mode TEXT NOT NULL DEFAULT 'plan',
                active_provider_thread_id TEXT,
                provider_instance_id TEXT,
                fork_run_ids_json TEXT,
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
}
