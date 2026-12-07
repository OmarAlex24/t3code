// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used)]

use serde_json::Value;
use t3_sqlite::queries::shell::{
    ShellLocation, ShellSubscriberOptions, archived_shell_snapshot, latest_application_sequence,
    read_shell_snapshot, subscribe_shell_snapshot,
};

const NOW: &str = "2026-01-01T00:04:30.000Z";

fn fixture() -> Value {
    t3_parity_harness::load_golden_json("orchestration/shell_projection.json")
}

fn open() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell_reference.sqlite");
    std::fs::copy(
        t3_parity_harness::golden_path("orchestration/shell_reference.sqlite"),
        &path,
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    (dir, conn)
}

/// The first differing key of two shell objects, for a diagnosable assert.
fn first_diff(actual: &Value, expected: &Value) -> String {
    let thread = actual["id"].as_str().unwrap_or("?");
    let keys: Vec<String> = expected
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    for key in keys {
        let expected_value = &expected[&key];
        let actual_value = &actual[&key];
        if actual_value != expected_value {
            return format!(
                "thread {thread} key {key}: expected {expected_value}, got {actual_value}"
            );
        }
    }
    for key in actual.as_object().map(|o| o.keys()).into_iter().flatten() {
        if expected[key].is_null() && !expected.as_object().unwrap().contains_key(key) {
            return format!("thread {thread} extra key {key}");
        }
    }
    format!("thread {thread}")
}

fn check(actual: &Value, expected: &Value, name: &str) {
    assert_eq!(
        serde_json::to_string(actual).unwrap(),
        serde_json::to_string(expected).unwrap(),
        "case {name}: {}",
        first_diff(actual, expected)
    );
}

#[test]
fn get_shell_snapshot_matches_the_fixture() {
    let fixture = fixture();
    let (_dir, conn) = open();
    let mut checked = 0;
    for (name, location, key) in [
        ("getShellSnapshot", ShellLocation::All, "getShellSnapshot"),
        (
            "getShellSnapshotArchive",
            ShellLocation::Archive,
            "getShellSnapshotArchive",
        ),
    ] {
        let actual = read_shell_snapshot(&conn, location).unwrap();
        check(&Value::Object(actual), &fixture[key], name);
        checked += 1;
    }
    assert_eq!(checked, 2, "case both snapshot locations were checked");
}

#[test]
fn the_rpc_snapshots_match_the_fixture() {
    let fixture = fixture();
    let (_dir, conn) = open();
    let mut checked = 0;
    let archived = archived_shell_snapshot(&conn).unwrap();
    check(
        &Value::Object(archived),
        &fixture["rpc"]["getArchivedShellSnapshot"],
        "rpc.getArchivedShellSnapshot",
    );
    let subscribed =
        subscribe_shell_snapshot(&conn, ShellSubscriberOptions::default(), NOW).unwrap();
    check(
        &Value::Object(subscribed),
        &fixture["rpc"]["subscribeShellFirst"],
        "rpc.subscribeShellFirst",
    );
    let trimmed = subscribe_shell_snapshot(
        &conn,
        ShellSubscriberOptions {
            omit_idle_subagents: true,
            omit_older_settled: true,
        },
        NOW,
    )
    .unwrap();
    check(
        &Value::Object(trimmed.clone()),
        &fixture["rpc"]["subscribeShellTrimmedFirst"],
        "rpc.subscribeShellTrimmedFirst",
    );
    checked += 3;
    let trimmed_keys: Vec<String> = trimmed["snapshot"]
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    assert_eq!(
        trimmed_keys,
        [
            "schemaVersion",
            "snapshotSequence",
            "threads",
            "archivedThreads",
            "projects",
            "olderSettled"
        ],
        "case rpc.subscribeShellTrimmedFirst key order"
    );
    assert_eq!(checked, 3, "case every rpc snapshot was checked");
    assert!(
        trimmed.get("resolvedRepositoryIdentityRoots").is_none(),
        "case rpc.subscribeShellTrimmedFirst has no resolvedRepositoryIdentityRoots"
    );
    let sequence = latest_application_sequence(&conn).unwrap();
    assert_eq!(
        sequence,
        fixture["latestApplicationSequence"].as_i64().unwrap(),
        "case latestApplicationSequence"
    );
}
