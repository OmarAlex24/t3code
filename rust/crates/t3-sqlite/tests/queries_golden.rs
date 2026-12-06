// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::{Value, json};
use t3_sqlite::error::SqliteError;
use t3_sqlite::queries::projects::{self, ProjectRow};
use t3_sqlite::queries::threads::{self, ThreadRow};

fn fixture() -> serde_json::Value {
    t3_parity_harness::load_golden_json("sqlite/wave1b_queries.json")
}

fn database(dir: &std::path::Path) -> PathBuf {
    let source = t3_parity_harness::golden_path("sqlite/wave1b_queries.sqlite");
    let target = dir.join("wave1b_queries.sqlite");
    std::fs::copy(&source, &target).unwrap();
    target
}

fn row_value<T: serde::Serialize>(row: &T) -> Value {
    serde_json::to_value(row).unwrap()
}

#[test]
fn project_rows_match_the_fixture() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(database(dir.path())).unwrap();

    let rows = projects::list_project_rows(&conn).unwrap();
    assert_eq!(rows.len(), 3, "project row count");
    let expected: Vec<ProjectRow> = serde_json::from_value(fixture["projectRows"].clone()).unwrap();
    assert_eq!(rows, expected, "project rows");
    assert_eq!(
        rows.iter().map(row_value).collect::<Vec<Value>>(),
        serde_json::from_value::<Vec<Value>>(fixture["projectRows"].clone()).unwrap(),
        "project rows serialized"
    );
}

#[test]
fn thread_rows_match_the_fixture() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(database(dir.path())).unwrap();

    let rows = threads::list_thread_rows(&conn).unwrap();
    assert_eq!(rows.len(), 4, "thread row count");
    let expected: Vec<ThreadRow> = serde_json::from_value(fixture["threadRows"].clone()).unwrap();
    assert_eq!(rows, expected, "thread rows");
    assert_eq!(
        rows.iter().map(row_value).collect::<Vec<Value>>(),
        serde_json::from_value::<Vec<Value>>(fixture["threadRows"].clone()).unwrap(),
        "thread rows serialized"
    );
}

#[test]
fn project_shells_serialize_byte_for_byte() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(database(dir.path())).unwrap();

    let shells = projects::list_project_shells(&conn).unwrap();
    assert_eq!(shells.len(), 2, "shell count");
    let encoded = serde_json::to_string(&shells).unwrap();
    assert_eq!(
        encoded,
        serde_json::to_string(&fixture["listProjectShells"]["output"]).unwrap(),
        "listProjectShells.output"
    );
    for (index, shell) in shells.iter().enumerate() {
        let keys: Vec<&String> = shell.keys().collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "title",
                "hasCustomTitle",
                "workspaceRoot",
                "repositoryIdentity",
                "defaultModelSelection",
                "defaultThreadEnvMode",
                "autoPull",
                "faviconPath",
                "projectIcon",
                "scripts",
                "trackedFolders",
                "pinnedAt",
                "archivedAt",
                "createdAt",
                "updatedAt",
            ],
            "shell {index} key order"
        );
    }
}

#[test]
fn a_non_bit_boolean_column_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = database(dir.path());
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let changed = conn
            .execute(
                "UPDATE projection_projects SET auto_pull = 2 \
                 WHERE project_id = (SELECT project_id FROM projection_projects \
                                     WHERE deleted_at IS NULL ORDER BY created_at ASC, project_id ASC LIMIT 1)",
                [],
            )
            .unwrap();
        assert_eq!(changed, 1, "one live project row was corrupted");
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    let error = projects::list_project_shells(&conn).unwrap_err();
    assert!(
        matches!(
            error,
            SqliteError::InvalidColumn { ref column, .. } if column == "autoPull"
        ),
        "expected InvalidColumn for autoPull, got {error:?}"
    );
}

#[test]
fn shell_thread_index_matches_the_snapshot_output() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(database(dir.path())).unwrap();

    let index = threads::read_shell_thread_index(&conn).unwrap();
    let output = &fixture["shellSnapshot"]["output"];
    assert_eq!(
        index.snapshot_sequence,
        output["snapshotSequence"].as_i64().unwrap(),
        "snapshotSequence"
    );
    for (key, entries) in [
        ("threads", &index.threads),
        ("archivedThreads", &index.archived_threads),
    ] {
        let expected = output[key].as_array().unwrap();
        assert!(!expected.is_empty(), "{key} is empty");
        assert_eq!(entries.len(), expected.len(), "{key} entry count");
        for (entry, shell) in entries.iter().zip(expected.iter()) {
            assert_eq!(json!(entry.payload["id"]), shell["id"], "{key} shell id");
            assert_eq!(
                json!(entry.project_id),
                shell["projectId"],
                "{key} projectId"
            );
            for field in ["title", "createdAt", "updatedAt", "archivedAt"] {
                assert_eq!(
                    entry.payload[field], shell[field],
                    "{key} shell {} of {}",
                    field, entry.thread_id
                );
            }
        }
    }
}
