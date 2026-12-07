//! Edge cases of the projection writer and the reducer that the golden fixtures do not cover:
//! recorded run fields survive a lifecycle rewrite, settle scripts queue, events for a missing
//! thread are ignored, and schema-optional keys never store a `null`.

// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{Value, json};
use t3_orchestrator::event_sink::DomainEvent;
use t3_orchestrator::projections;
use t3_orchestrator::reducer::{OrchestratorError, ReducerContext, ThreadState, decide};

const NOW: &str = "2026-01-01T00:00:00.000Z";

fn fresh_database() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    t3_sqlite::migrations::run_all(&mut conn).unwrap();
    conn
}

/// The first `thread.created` and `run.created` payloads of the replay fixture.
fn fixture_payloads(kind: &str) -> Value {
    let fixture = t3_parity_harness::load_golden_json("orchestration/transcript_replay.json");
    let mut found: Option<Value> = None;
    for run in fixture["runs"].as_array().unwrap() {
        for record in run["events"].as_array().unwrap() {
            let event = &record["event"];
            if event["type"].as_str() == Some(kind) {
                found = Some(event["payload"].clone());
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    found.expect("the fixture carries a {kind} event")
}

fn event(kind: &str, thread_id: &str, payload: &Value) -> DomainEvent {
    DomainEvent::parse(&json!({
        "id": format!("event:edge:{kind}:{thread_id}"),
        "type": kind,
        "threadId": thread_id,
        "occurredAt": NOW,
        "payload": payload.clone(),
    }))
    .unwrap()
}

fn apply(conn: &mut Connection, kind: &str, thread_id: &str, payload: &Value) {
    let event = event(kind, thread_id, payload);
    let tx = conn.transaction().unwrap();
    projections::apply(&tx, &event).unwrap();
    tx.commit().unwrap();
}

fn payload_of(conn: &Connection, table: &str, key_column: &str, key: &str) -> Option<Value> {
    let json: Option<String> = conn
        .query_row(
            &format!("SELECT payload_json FROM {table} WHERE {key_column} = ?1"),
            rusqlite::params![key],
            |row| row.get(0),
        )
        .unwrap();
    json.map(|json| serde_json::from_str(&json).unwrap())
}

fn count_rows(conn: &Connection, table: &str, where_sql: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} {where_sql}"),
        [],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
}

#[test]
fn edge_run_preservation() {
    let mut conn = fresh_database();
    let mut created = fixture_payloads("run.created");
    created["delegatedCompletion"] = json!({ "state": "delivered" });
    created["restartCancelledBackgroundWork"] = json!({ "cancelled": true });
    created["explicitQueue"] = json!(3);
    created["output"] = json!({ "text": "recorded output" });
    let thread_id = created["threadId"].as_str().unwrap().to_owned();
    let run_id = created["id"].as_str().unwrap().to_owned();
    apply(&mut conn, "run.created", &thread_id, &created);

    let mut updated = created.as_object().unwrap().clone();
    for key in [
        "delegatedCompletion",
        "restartCancelledBackgroundWork",
        "explicitQueue",
        "output",
    ] {
        updated.remove(key);
    }
    updated["status"] = json!("completed");
    apply(
        &mut conn,
        "run.updated",
        &thread_id,
        &Value::Object(updated),
    );

    let stored = payload_of(&conn, "orchestration_v2_projection_runs", "run_id", &run_id)
        .expect("the run row exists");
    for (key, expected) in [
        ("delegatedCompletion", json!({ "state": "delivered" })),
        (
            "restartCancelledBackgroundWork",
            json!({ "cancelled": true }),
        ),
        ("explicitQueue", json!(3)),
        ("output", json!({ "text": "recorded output" })),
    ] {
        assert_eq!(
            stored[key], expected,
            "run.updated dropped the recorded {key}"
        );
    }
    assert_eq!(stored["status"], json!("completed"));
}

#[test]
fn edge_settle_script() {
    let mut conn = fresh_database();
    let created = fixture_payloads("thread.created");
    let thread_id = created["id"].as_str().unwrap().to_owned();
    apply(&mut conn, "thread.created", &thread_id, &created);

    let settled_at = "2026-01-01T00:05:00.000Z";
    let mut settled = created.as_object().unwrap().clone();
    settled["settledOverride"] = json!("settled");
    settled["worktreePath"] = json!("/w");
    settled["settledAt"] = json!(settled_at);
    settled["updatedAt"] = json!(settled_at);
    apply(
        &mut conn,
        "thread.settled",
        &thread_id,
        &Value::Object(settled.clone()),
    );

    let row: (String, String) = conn
        .query_row(
            "SELECT thread_id, settled_at FROM pending_settle_scripts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the settle script queued");
    assert_eq!(row.0, thread_id);
    assert_eq!(row.1, settled_at);

    // A re-emitted settlement keeps its `settledAt`: the thread row already carries it, so the
    // `NOT EXISTS` guard skips the insert and the row stays as it was.
    apply(
        &mut conn,
        "thread.settled",
        &thread_id,
        &Value::Object(settled.clone()),
    );
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM pending_settle_scripts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1, "the re-emitted settlement queues nothing new");
    let unchanged: String = conn
        .query_row(
            "SELECT settled_at FROM pending_settle_scripts WHERE thread_id = ?1",
            rusqlite::params![thread_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unchanged, settled_at);

    // A settlement without a worktree path queues no script.
    let mut settled_no_worktree = settled;
    settled_no_worktree["worktreePath"] = json!(null);
    settled_no_worktree["settledAt"] = json!("2026-01-01T00:06:00.000Z");
    apply(
        &mut conn,
        "thread.settled",
        &thread_id,
        &Value::Object(settled_no_worktree),
    );
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM pending_settle_scripts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1, "a null worktreePath inserts nothing");
}

#[test]
fn edge_missing_thread_provider_thread() {
    let mut conn = fresh_database();
    let missing = "thread:does-not-exist";
    let provider_thread = json!({
        "id": "provider-thread:edge:missing",
        "appThreadId": missing,
        "ownerNodeId": null,
        "providerInstanceId": "codex",
        "driver": "codex",
        "providerSessionId": "session:edge:missing",
        "status": "loaded",
        "firstRunOrdinal": 1,
        "lastRunOrdinal": 1,
        "updatedAt": NOW,
    });
    apply(
        &mut conn,
        "provider-thread.updated",
        missing,
        &provider_thread,
    );
    let visit = json!({ "lastVisitedAt": NOW, "opens": null });
    apply(&mut conn, "thread.visit-recorded", missing, &visit);

    assert_eq!(
        count_rows(
            &conn,
            "orchestration_v2_projection_threads",
            &format!("WHERE thread_id = '{missing}'")
        ),
        0,
        "the provider-thread UPDATE for a missing thread writes no row"
    );
    assert_eq!(
        count_rows(
            &conn,
            "orchestration_v2_projection_provider_threads",
            "WHERE provider_thread_id = 'provider-thread:edge:missing'"
        ),
        1,
        "the provider thread row itself still lands"
    );
}

#[test]
fn edge_optional_keys() {
    let mut conn = fresh_database();
    let mut created = fixture_payloads("thread.created");
    let object = created.as_object_mut().unwrap();
    object.insert("pullRequests".to_owned(), json!(null));
    object.insert("opens".to_owned(), json!(null));
    object.insert("pinnedAt".to_owned(), json!(null));
    let thread_id = created["id"].as_str().unwrap().to_owned();
    apply(&mut conn, "thread.created", &thread_id, &created);

    let stored = payload_of(
        &conn,
        "orchestration_v2_projection_threads",
        "thread_id",
        &thread_id,
    )
    .expect("the thread row exists");
    assert!(
        stored.get("pullRequests").is_none(),
        "a null pullRequests key is omitted: {stored}"
    );
    assert!(stored.get("opens").is_none(), "a null opens key is omitted");
    assert!(
        stored.get("pinnedAt").is_some_and(Value::is_null),
        "a nullable pinnedAt stays present as null"
    );
}

#[test]
fn reducer_rejects_unsupported_commands_before_reading_the_thread() {
    let ctx = ReducerContext {
        now: NOW.to_owned(),
        event_ids: Vec::new(),
        effect_ids: Vec::new(),
        provider_drivers: BTreeMap::new(),
        workspace_cwd: None,
    };
    let state = ThreadState::default();
    for command in [
        json!({"type": "thread.fork", "commandId": "c1", "sourceThreadId": "t1", "threadId": "t2"}),
        json!({"type": "thread.fork", "commandId": "c1"}),
    ] {
        let error = decide(&state, &command, &ctx)
            .err()
            .unwrap_or_else(|| panic!("case {command} must be unsupported"));
        assert_eq!(
            error,
            OrchestratorError::Unsupported {
                command_type: "thread.fork".to_owned(),
                detail: "no planner".to_owned(),
            },
            "case {command}"
        );
        assert_eq!(
            error.tag(),
            "OrchestratorReducerUnsupportedError",
            "case {command}"
        );
    }
}
