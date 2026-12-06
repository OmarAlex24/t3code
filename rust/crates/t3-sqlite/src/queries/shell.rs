//! Shell snapshot reads for the live RPC handlers (lane F1-09B).

use serde_json::{Map, Value};

use crate::error::SqliteError;
use crate::queries::projects::list_project_shells;
use crate::queries::threads::read_shell_thread_index;

/// `OrchestrationEventStore.latestApplicationSequence`: the shell snapshot's high water mark.
pub fn latest_application_sequence(conn: &rusqlite::Connection) -> Result<i64, SqliteError> {
    // The OR planner otherwise scans every V2 event instead of seeking the final sequence.
    let sequence: Option<i64> = conn.query_row(
        "SELECT MAX(sequence) FROM orchestration_events \
         INDEXED BY idx_orchestration_events_application_high_water \
         WHERE aggregate_kind = 'project' \
            OR (application_event_version = 2 AND aggregate_kind = 'thread')",
        [],
        |row| row.get(0),
    )?;
    Ok(sequence.unwrap_or(0))
}

/// `ProjectionStore.getShellSnapshot()` plus `ProjectStore.listShells()`, read as one snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellSnapshotParts {
    /// `latestApplicationSequence`.
    pub snapshot_sequence: i64,
    /// Live thread payloads, in the snapshot's row order.
    pub threads: Vec<Map<String, Value>>,
    /// Archived thread payloads, in the snapshot's row order.
    pub archived_threads: Vec<Map<String, Value>>,
    /// Live project shells, in `listProjectShells` order.
    pub projects: Vec<Map<String, Value>>,
}

/// `ShellStream.loadShellSnapshotParts`: the sequence, the threads and the project shells agree.
pub fn read_shell_snapshot_parts(
    conn: &rusqlite::Connection,
) -> Result<ShellSnapshotParts, SqliteError> {
    // The three reads share one snapshot, so an autocommit connection gets a read transaction.
    let transaction = if conn.is_autocommit() {
        Some(conn.unchecked_transaction()?)
    } else {
        None
    };
    let snapshot_sequence = latest_application_sequence(conn)?;
    let index = read_shell_thread_index(conn)?;
    let projects = list_project_shells(conn)?;
    if let Some(transaction) = transaction {
        transaction.commit()?;
    }
    Ok(ShellSnapshotParts {
        snapshot_sequence,
        threads: index
            .threads
            .into_iter()
            .map(|entry| entry.payload)
            .collect(),
        archived_threads: index
            .archived_threads
            .into_iter()
            .map(|entry| entry.payload)
            .collect(),
        projects,
    })
}

#[cfg(test)]
mod tests {
    use t3_parity_harness::load_golden_json;

    use super::{latest_application_sequence, read_shell_snapshot_parts};

    fn copy_golden_database() -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("wave1b_queries.sqlite");
        std::fs::copy(
            t3_parity_harness::golden_path("sqlite/wave1b_queries.sqlite"),
            &target,
        )
        .expect("copy golden database");
        let conn = rusqlite::Connection::open(&target).expect("open golden database copy");
        (dir, conn)
    }

    #[test]
    fn the_high_water_sequence_matches_the_sql_by_hand() {
        let (_dir, conn) = copy_golden_database();
        let expected: Option<i64> = conn
            .query_row(
                "SELECT MAX(sequence) FROM orchestration_events",
                [],
                |row| row.get(0),
            )
            .expect("hand query");
        let expected = expected.unwrap_or(0);
        assert_eq!(
            latest_application_sequence(&conn).expect("sequence"),
            expected,
            "case wave1b latest_application_sequence"
        );
    }

    /// Thread ids in wire order, the part of a snapshot the shell queries own.
    fn thread_ids(threads: &[serde_json::Map<String, serde_json::Value>]) -> Vec<String> {
        threads
            .iter()
            .map(|thread| thread["id"].as_str().expect("thread id").to_owned())
            .collect()
    }

    #[test]
    fn the_snapshot_parts_match_the_golden_fixture() {
        let (_dir, conn) = copy_golden_database();
        let golden = load_golden_json("sqlite/wave1b_queries.json");
        let parts = read_shell_snapshot_parts(&conn).expect("snapshot parts");

        let expected_threads = golden["shellSnapshot"]["output"]["threads"]
            .as_array()
            .expect("golden threads");
        let expected_archived = golden["shellSnapshot"]["output"]["archivedThreads"]
            .as_array()
            .expect("golden archivedThreads");
        let expected_shells = golden["listProjectShells"]["output"]
            .as_array()
            .expect("golden project shells");
        assert!(
            !expected_threads.is_empty() && !expected_archived.is_empty(),
            "case golden fixture is not empty"
        );

        // The golden shells are assembled from the run, item-count and provider-thread joins that
        // `Shell.ts` reads on top of the thread rows, so the fixture is compared on selection,
        // order and the project shells instead of the fully assembled thread objects.
        assert_eq!(
            thread_ids(&parts.threads),
            expected_threads
                .iter()
                .map(|thread| thread["id"].as_str().expect("golden thread id"))
                .collect::<Vec<_>>(),
            "case wave1b shellSnapshot threads"
        );
        assert_eq!(
            thread_ids(&parts.archived_threads),
            expected_archived
                .iter()
                .map(|thread| thread["id"].as_str().expect("golden thread id"))
                .collect::<Vec<_>>(),
            "case wave1b shellSnapshot archivedThreads"
        );
        assert_eq!(
            serde_json::to_value(&parts.projects).expect("encode projects"),
            serde_json::Value::Array(expected_shells.clone()),
            "case wave1b listProjectShells output"
        );
        assert_eq!(
            parts.snapshot_sequence,
            golden["shellSnapshot"]["output"]["snapshotSequence"]
                .as_i64()
                .expect("golden snapshotSequence"),
            "case wave1b shellSnapshot snapshotSequence"
        );
    }

    #[test]
    fn an_empty_database_reads_no_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let conn = rusqlite::Connection::open(dir.path().join("empty.sqlite")).expect("open");
        conn.execute_batch(
            "CREATE TABLE orchestration_events (
                sequence INTEGER PRIMARY KEY,
                aggregate_kind TEXT NOT NULL,
                application_event_version INTEGER NOT NULL DEFAULT 1
             );
             CREATE INDEX idx_orchestration_events_application_high_water
                ON orchestration_events (aggregate_kind, application_event_version, sequence);
             CREATE TABLE orchestration_v2_projection_threads (
                thread_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                deleted_at TEXT
             );
             CREATE TABLE projection_projects (
                project_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                has_custom_title INTEGER NOT NULL,
                workspace_root TEXT NOT NULL,
                default_model_selection_json TEXT,
                default_thread_env_mode TEXT,
                auto_pull INTEGER NOT NULL,
                favicon_path TEXT,
                project_icon_json TEXT,
                scripts_json TEXT NOT NULL,
                tracked_folders_json TEXT NOT NULL,
                pinned_at TEXT,
                archived_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                deleted_at TEXT
             );",
        )
        .expect("seed empty database");
        let parts = read_shell_snapshot_parts(&conn).expect("empty snapshot parts");
        assert_eq!(parts.snapshot_sequence, 0, "case empty database sequence");
        assert!(parts.threads.is_empty(), "case empty database threads");
        assert!(
            parts.archived_threads.is_empty(),
            "case empty database archived threads"
        );
        assert!(parts.projects.is_empty(), "case empty database projects");
    }
}
