// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use t3_orchestrator::event_sink::{self, CommitCommandInput, EventSinkError, RejectedCommandInput};

/// The fixture's TestClock instant; the sink stamps outbox rows with it.
const NOW: &str = "2026-01-01T00:00:00.000Z";

/// Tables the fixture compares, each with the key its exporter ordered by.
const SINK_TABLES: [(&str, &str); 11] = [
    ("orchestration_events", "sequence"),
    ("orchestration_command_receipts", "command_id"),
    ("orchestration_v2_effect_outbox", "effect_id"),
    ("orchestration_v2_projection_threads", "thread_id"),
    ("orchestration_v2_projection_runs", "run_id"),
    ("orchestration_v2_projection_messages", "message_id"),
    ("orchestration_v2_projection_turn_items", "turn_item_id"),
    (
        "orchestration_v2_turn_item_positions",
        "thread_id, turn_item_id",
    ),
    (
        "orchestration_v2_projection_turn_item_counts",
        "thread_id, run_key",
    ),
    (
        "orchestration_v2_projection_thread_item_counts",
        "thread_id",
    ),
    ("orchestration_v2_projection_metadata", "projection_name"),
];

fn fresh_database(dir: &Path) -> Connection {
    let source = t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite");
    let target = dir.join("reference_statev2.sqlite");
    std::fs::copy(&source, &target).unwrap();
    let conn = Connection::open(&target).unwrap();
    // The reference database already carries the migration's `thread-projections` row.
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_metadata
             WHERE projection_name = 'thread-projections'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(rows == 1, "the reference database seeds the metadata row");
    conn
}

fn table_rows(conn: &Connection, table: &str, order_by: &str) -> Vec<Value> {
    let mut statement = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY {order_by}"))
        .unwrap();
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let rows = statement
        .query_map([], |row| {
            let mut object = serde_json::Map::new();
            for (index, name) in columns.iter().enumerate() {
                let value = match row.get_ref(index).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(value) => json!(value),
                    rusqlite::types::ValueRef::Real(value) => json!(value),
                    rusqlite::types::ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                    rusqlite::types::ValueRef::Blob(blob) => json!(blob.to_vec()),
                };
                object.insert(name.clone(), value);
            }
            Ok(Value::Object(object))
        })
        .unwrap();
    rows.collect::<Result<Vec<_>, _>>().unwrap()
}

fn snapshot(conn: &Connection) -> Vec<(String, Vec<Value>)> {
    SINK_TABLES
        .iter()
        .map(|(table, key)| ((*table).to_owned(), table_rows(conn, table, key)))
        .collect()
}

/// A metadata row the sink never wrote keeps the migration's wall-clock `updated_at`, which the
/// fixture records as `<wall-clock>`; every sink-written value, `updated_at` included, is exact.
fn expected_rows(rows: &[Value], actual: &[Value]) -> Vec<Value> {
    rows.iter()
        .zip(actual)
        .map(|(row, actual_row)| {
            let mut row = row.clone();
            if row["updated_at"].as_str() == Some("<wall-clock>") {
                row["updated_at"] = actual_row["updated_at"].clone();
            }
            row
        })
        .collect()
}

fn run_step(conn: &mut Connection, step: &Value) -> Result<Value, EventSinkError> {
    let op = step["op"].as_str().unwrap_or_default();
    let input = &step["input"];
    match op {
        "commitCommand" => {
            let input: CommitCommandInput = serde_json::from_value(input.clone()).unwrap();
            let outcome = event_sink::commit_command(conn, &input, NOW)?;
            Ok(json!({ "ok": outcome.to_json() }))
        }
        "commitRejectedCommand" => {
            let input: RejectedCommandInput = serde_json::from_value(input.clone()).unwrap();
            let receipt = event_sink::commit_rejected_command(conn, &input)?;
            Ok(json!({
                "ok": {
                    "receipt": serde_json::to_value(receipt).unwrap(),
                    "storedEvents": [],
                }
            }))
        }
        "write" => {
            let events = input["events"].as_array().cloned().unwrap_or_default();
            let stored = event_sink::write(conn, &events, NOW)?;
            Ok(json!({ "ok": { "storedEvents": serde_json::to_value(stored).unwrap() } }))
        }
        other => panic!("unknown step op {other}"),
    }
}

fn error_view(error: &EventSinkError) -> Value {
    let mut view = serde_json::Map::new();
    view.insert("tag".to_owned(), json!(error.tag()));
    view.insert("message".to_owned(), json!(error.to_string()));
    if let Some(command_id) = error.command_id() {
        view.insert("commandId".to_owned(), json!(command_id));
    }
    if let Some((tag, message)) = error.cause() {
        view.insert(
            "cause".to_owned(),
            json!({ "tag": tag, "message": message }),
        );
    }
    Value::Object(view)
}

fn fixture() -> Value {
    t3_parity_harness::load_golden_json("orchestration/event_sink_cases.json")
}

#[test]
fn event_sink_cases_match_golden() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(!cases.is_empty(), "the fixture has no cases");
    let mut checked = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let temp = tempfile::tempdir().unwrap();
        let mut conn = fresh_database(temp.path());
        let steps = case["steps"].as_array().unwrap();
        let expected_outcomes = case["outcomes"].as_array().unwrap();
        assert_eq!(
            steps.len(),
            expected_outcomes.len(),
            "case {name} step count"
        );
        for (index, (step, expected)) in steps.iter().zip(expected_outcomes).enumerate() {
            let actual = match run_step(&mut conn, step) {
                Ok(value) => value,
                Err(error) => json!({ "error": error_view(&error) }),
            };
            assert_eq!(actual, *expected, "case {name} step {index}");
        }
        for (table, key) in SINK_TABLES {
            let fixture_rows = case["tables"][table].as_array().unwrap();
            let actual = table_rows(&conn, table, key);
            assert_eq!(
                actual.len(),
                fixture_rows.len(),
                "case {name} table {table} row count"
            );
            let expected = expected_rows(fixture_rows, &actual);
            assert_eq!(actual, expected, "case {name} table {table}");
        }
        checked += 1;
    }
    assert_eq!(checked, cases.len(), "every fixture case ran");
    assert_eq!(checked, 8, "the fixture holds 8 cases");
}

fn thread_created(thread_id: &str, second: u64) -> Value {
    let at = format!("2026-01-01T00:00:{second:02}.000Z");
    json!({
        "id": format!("event:sink:{thread_id}:created"),
        "type": "thread.created",
        "threadId": thread_id,
        "providerInstanceId": "codex",
        "occurredAt": at,
        "payload": {
            "createdBy": "user",
            "creationSource": "web",
            "id": thread_id,
            "projectId": "project-alpha",
            "title": format!("Sink {thread_id}"),
            "providerInstanceId": "codex",
            "modelSelection": { "instanceId": "codex", "model": "gpt-5" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "branch": null,
            "worktreePath": null,
            "pullRequests": [],
            "activeProviderThreadId": null,
            "lineage": {
                "parentThreadId": null,
                "relationshipToParent": null,
                "rootThreadId": thread_id,
            },
            "forkedFrom": null,
            "createdAt": at,
            "updatedAt": at,
            "archivedAt": null,
            "settledOverride": null,
            "settledAt": null,
            "snoozedUntil": null,
            "snoozedAt": null,
            "lastVisitedAt": null,
            "deletedAt": null,
        }
    })
}

fn commit_input(thread_id: &str, second: u64, events: Vec<Value>) -> CommitCommandInput {
    CommitCommandInput {
        command_id: "cmd:sink:create".to_owned(),
        thread_id: thread_id.to_owned(),
        command_type: "thread.create".to_owned(),
        accepted_at: format!("2026-01-01T00:00:{second:02}.000Z"),
        events,
        effects: Vec::new(),
    }
}

#[test]
fn committing_the_same_command_three_times_writes_one_batch() {
    let temp = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(temp.path());
    let input = commit_input("sink-idem", 1, vec![thread_created("sink-idem", 1)]);
    let first = event_sink::commit_command(&mut conn, &input, NOW).unwrap();
    assert!(first.committed);
    assert_eq!(first.stored_events.len(), 1);
    for _ in 1..3 {
        let replay = event_sink::commit_command(&mut conn, &input, NOW).unwrap();
        assert!(!replay.committed, "a replay commits nothing");
        assert_eq!(replay.receipt, first.receipt);
        assert_eq!(replay.stored_events, first.stored_events);
    }
    assert_eq!(
        table_rows(&conn, "orchestration_events", "sequence"),
        vec![json!({
            "sequence": 1,
            "event_id": "event:sink:sink-idem:created",
            "aggregate_kind": "thread",
            "stream_id": "sink-idem",
            "stream_version": 0,
            "event_type": "thread.created",
            "occurred_at": "2026-01-01T00:00:01.000Z",
            "command_id": "cmd:sink:create",
            "causation_event_id": null,
            "correlation_id": "cmd:sink:create",
            "actor_kind": "server",
            "payload_json": thread_created("sink-idem", 1)["payload"].to_string(),
            "metadata_json": "{\"providerInstanceId\":\"codex\"}",
            "application_event_version": 2,
        })],
        "one event row survives three commits"
    );
    assert_eq!(
        table_rows(&conn, "orchestration_command_receipts", "command_id").len(),
        1
    );
    assert_eq!(
        table_rows(&conn, "orchestration_v2_projection_threads", "thread_id").len(),
        1
    );
    assert_eq!(
        table_rows(
            &conn,
            "orchestration_v2_projection_metadata",
            "projection_name"
        )[0]["last_sequence"],
        json!(1)
    );
}

#[test]
fn a_failure_mid_batch_leaves_every_table_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(temp.path());
    let input = commit_input("sink-atomic", 1, vec![thread_created("sink-atomic", 1)]);
    event_sink::commit_command(&mut conn, &input, NOW).unwrap();
    let before = snapshot(&conn);

    let mut failing = commit_input(
        "sink-atomic",
        2,
        vec![thread_created("sink-atomic-fail", 2)],
    );
    failing.command_id = "cmd:sink:atomic".to_owned();
    failing.thread_id = "sink-atomic-fail".to_owned();
    // The outbox row's `command_id` is NOT NULL, so this insert fails after the event and the
    // projection write already ran inside the same transaction.
    failing.effects = vec![json!({
        "id": "effect:sink-atomic:start",
        "threadId": "sink-atomic-fail",
        "request": { "type": "provider-turn.start" },
    })];

    let error = event_sink::commit_command(&mut conn, &failing, NOW).unwrap_err();
    assert_eq!(error.tag(), "EventSinkWriteError", "case rollback");
    assert_eq!(
        error.to_string(),
        "Failed to write 1 orchestration V2 event(s).",
        "case rollback"
    );

    for (table, key) in SINK_TABLES {
        let expected = before
            .iter()
            .find(|(name, _)| name == table)
            .map_or_else(Vec::new, |(_, rows)| rows.clone());
        let actual = table_rows(&conn, table, key);
        assert_eq!(actual, expected, "table {table} after the failed commit");
    }
}

#[test]
fn a_rejected_receipt_short_circuits_a_later_commit() {
    let temp = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(temp.path());
    let rejected = event_sink::commit_rejected_command(
        &mut conn,
        &RejectedCommandInput {
            command_id: "cmd:sink:rejected".to_owned(),
            thread_id: "sink-rejected".to_owned(),
            command_type: "thread.archive".to_owned(),
            rejected_at: "2026-01-01T00:16:41.000Z".to_owned(),
            error: "Thread sink-rejected does not exist.".to_owned(),
        },
    )
    .unwrap();
    assert_eq!(rejected.status, "rejected");
    assert_eq!(rejected.result_sequence, 0);
    let mut replay_input =
        commit_input("sink-rejected", 2, vec![thread_created("sink-rejected", 2)]);
    replay_input.command_id = "cmd:sink:rejected".to_owned();
    let replay = event_sink::commit_command(&mut conn, &replay_input, NOW).unwrap();
    assert!(!replay.committed);
    assert!(replay.stored_events.is_empty());
    assert_eq!(replay.receipt.status, "rejected");
    assert_eq!(
        table_rows(&conn, "orchestration_events", "sequence"),
        Vec::<Value>::new()
    );
}

#[test]
fn a_duplicate_event_id_rolls_the_command_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut conn = fresh_database(temp.path());
    let first = commit_input("sink-dup", 1, vec![thread_created("sink-dup", 1)]);
    event_sink::commit_command(&mut conn, &first, NOW).unwrap();
    let mut second = commit_input("sink-dup", 2, vec![thread_created("sink-dup", 2)]);
    second.command_id = "cmd:sink:dispatch".to_owned();
    second.thread_id = "sink-dup".to_owned();
    second.command_type = "message.dispatch".to_owned();
    let duplicate = thread_created("sink-dup", 2);
    second.events = vec![duplicate.clone(), duplicate];
    let error = event_sink::commit_command(&mut conn, &second, NOW).unwrap_err();
    assert_eq!(error.tag(), "EventSinkWriteError");
    assert_eq!(
        error.to_string(),
        "Failed to write 2 orchestration V2 event(s)."
    );
    assert_eq!(
        error.cause(),
        Some((
            "EventStoreAppendEventsError",
            "Failed to append 2 agent orchestration event(s).".to_owned()
        ))
    );
    assert_eq!(
        table_rows(&conn, "orchestration_events", "sequence").len(),
        1,
        "only the first command's event survives"
    );
    assert_eq!(
        table_rows(&conn, "orchestration_command_receipts", "command_id").len(),
        1
    );
}
