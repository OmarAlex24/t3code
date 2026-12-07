//! The reducer/sink loop: every decision the reducer emits must commit through the event sink.
//!
//! The TS orchestrator hands `dispatch`'s `events` and `effects` straight to
//! `EventSink.commitCommand`, so the sink's projection writers have to accept every event the
//! reducer can produce. This replays `golden/orchestration/reducer_cases.json`'s thread cases into
//! a real database and asserts none of them is refused.

// reason: tests may panic on an unexpected fixture shape or a sink refusal.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{Value, json};
use t3_orchestrator::event_sink::{CommitCommandInput, commit_command};
use t3_orchestrator::reducer::{Decision, ReducerContext, ThreadState, decide};

fn context(case: &Value) -> ReducerContext {
    let strings = |key: &str| {
        case["context"][key]
            .as_array()
            .unwrap_or_else(|| panic!("case has no {key}: {case}"))
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect::<Vec<String>>()
    };
    ReducerContext {
        now: case["context"]["now"].as_str().unwrap().to_owned(),
        event_ids: strings("eventIds"),
        effect_ids: strings("effectIds"),
        provider_drivers: BTreeMap::from([("codex".to_owned(), "codex".to_owned())]),
        workspace_cwd: None,
    }
}

/// The effect rows the sink stores: `type` is outbox metadata, not part of the stored request.
fn stored_effects(effects: &[Value]) -> Vec<Value> {
    effects
        .iter()
        .map(|effect| {
            json!({
                "id": effect["id"],
                "commandId": effect["commandId"],
                "threadId": effect["threadId"],
                "request": effect["request"],
                "availableAt": effect["availableAt"],
            })
        })
        .collect()
}

fn commit_input(decision: &Decision, case: &Value) -> CommitCommandInput {
    let command = &case["command"];
    let thread_id = decision
        .events
        .first()
        .and_then(|event| event["threadId"].as_str())
        .or_else(|| command["threadId"].as_str())
        .unwrap_or_else(|| panic!("case {} names no thread", case["name"]))
        .to_owned();
    CommitCommandInput {
        command_id: command["commandId"].as_str().unwrap().to_owned(),
        thread_id,
        command_type: command["type"].as_str().unwrap().to_owned(),
        accepted_at: context(case).now,
        events: decision.events.clone(),
        effects: stored_effects(&decision.effects),
    }
}

#[test]
fn every_reducer_decision_commits_through_the_sink() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reference_statev2.sqlite");
    std::fs::copy(
        t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite"),
        &db,
    )
    .unwrap();
    let mut conn = Connection::open(&db).unwrap();

    let fixture = t3_parity_harness::load_golden_json("orchestration/reducer_cases.json");
    let cases = fixture["threadCases"]
        .as_array()
        .unwrap_or_else(|| panic!("the fixture has no thread cases: {fixture}"));
    assert!(
        !cases.is_empty(),
        "the fixture must carry cases, got {:?}",
        fixture["threadCases"]
    );

    let mut failures = Vec::new();
    let mut committed = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let state = ThreadState {
            thread: case["state"]["thread"].as_object().cloned(),
        };
        let outcome = decide(&state, &case["command"], &context(case));
        let Ok(decision) = outcome else {
            // A rejected command reaches the sink as a receipt, not as events.
            continue;
        };
        let input = commit_input(&decision, case);
        match commit_command(&mut conn, &input, &input.accepted_at.clone()) {
            Ok(outcome) => {
                assert!(
                    outcome.committed,
                    "case {name} replayed: command {}",
                    input.command_id
                );
                committed += 1;
            }
            Err(error) => failures.push(format!(
                "case {name}: {error} (events {})",
                input.events.len()
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} decisions the sink refused:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        committed > 0,
        "no decision reached the sink, only {} cases ran",
        cases.len()
    );
    // The reducer's own events are now stored, so the sink's event log agrees with the replay.
    let mut types = std::collections::BTreeSet::new();
    for row in conn
        .prepare("SELECT DISTINCT event_type FROM orchestration_events ORDER BY event_type")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
    {
        types.insert(row.unwrap());
    }
    let stored: i64 = conn
        .query_row("SELECT COUNT(*) FROM orchestration_events", [], |row| {
            row.get(0)
        })
        .unwrap();
    // The writers this crate added exist because the reducer emits these; the loop proves they run.
    for event_type in [
        "run-attempt.created",
        "run-attempt.updated",
        "node.updated",
        "checkpoint-scope.created",
        "provider-thread.updated",
        "thread.visit-recorded",
    ] {
        assert!(
            types.contains(event_type),
            "no case emitted {event_type}; the fixture cases are {:?}",
            cases
                .iter()
                .filter_map(|case| case["name"].as_str())
                .collect::<Vec<_>>()
        );
    }
    assert!(stored > 0, "the sink stored no events");
}

/// The `OrchestrationV2ThreadProjection` a command reads, rebuilt from the projection tables the
/// sink wrote, so each decision below reads what the previous commit projected.
fn load_state(conn: &Connection, thread_id: &str) -> ThreadState {
    let payloads = |sql: &str| -> Vec<Value> {
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([thread_id], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
            .collect()
    };
    let thread = payloads(
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
    );
    let Some(thread) = thread.into_iter().next() else {
        return ThreadState { thread: None };
    };
    let table = |name: &str, order: &str| {
        Value::Array(payloads(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{name}
             WHERE thread_id = ?1 ORDER BY {order}"
        )))
    };
    let projection = json!({
        "thread": thread,
        "runs": table("runs", "ordinal"),
        "attempts": table("run_attempts", "rowid"),
        "nodes": table("nodes", "rowid"),
        "messages": table("messages", "rowid"),
        "turnItems": table("turn_items", "ordinal"),
        "providerThreads": table("provider_threads", "rowid"),
        "providerSessions": table("provider_sessions", "rowid"),
        "runtimeRequests": table("runtime_requests", "rowid"),
        "checkpointScopes": table("checkpoint_scopes", "rowid"),
        "subagents": table("subagents", "rowid"),
    });
    ThreadState {
        thread: projection.as_object().cloned(),
    }
}

fn scalar(conn: &Connection, sql: &str) -> Value {
    conn.query_row(sql, [], |row| {
        Ok(match row.get_ref(0)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(value) => json!(value),
            rusqlite::types::ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
            other => panic!("unexpected column {other:?}"),
        })
    })
    .unwrap()
}

/// `thread.create`, a started dispatch, a queued dispatch, a visit, the queued run's cancel and
/// the started run's interrupt.
fn lifecycle_commands(thread_id: &str) -> Vec<Value> {
    let run = |ordinal: u32| format!("run:thread:{thread_id}:ordinal:{ordinal}");
    let dispatch = |n: u32, mode: &str| {
        json!({
            "type": "message.dispatch", "createdBy": "user", "creationSource": "web",
            "commandId": format!("cmd:message:{n}"), "threadId": thread_id,
            "messageId": format!("message:{thread_id}:{n}"), "text": format!("Message {n}"),
            "attachments": [], "dispatchMode": { "type": mode },
        })
    };
    vec![
        json!({
            "type": "thread.create", "createdBy": "user", "creationSource": "web",
            "commandId": "cmd:create", "threadId": thread_id, "projectId": "project-alpha",
            "title": "Loop", "modelSelection": { "instanceId": "codex", "model": "gpt-5" },
            "runtimeMode": "full-access", "interactionMode": "default",
            "branch": null, "worktreePath": null,
        }),
        dispatch(1, "start_immediately"),
        dispatch(2, "queue_after_active"),
        json!({
            "type": "thread.visit", "commandId": "cmd:visit", "threadId": thread_id,
            "visitedAt": "2026-01-01T00:01:03.000Z", "opened": true,
        }),
        json!({
            "type": "queued-run.cancel", "commandId": "cmd:cancel", "threadId": thread_id,
            "runId": run(2),
        }),
        json!({
            "type": "run.interrupt", "commandId": "cmd:interrupt", "threadId": thread_id,
            "runId": run(1),
        }),
    ]
}

/// The rows each reducer event projected: runs, attempts, nodes, scope, provider thread, visit.
fn assert_projected_rows(conn: &Connection, thread_id: &str) {
    let status = |id: &str, table: &str, key: &str| {
        scalar(
            conn,
            &format!("SELECT status FROM orchestration_v2_projection_{table} WHERE {key} = '{id}'"),
        )
    };
    assert_eq!(
        status(
            &format!("run:thread:{thread_id}:ordinal:1"),
            "runs",
            "run_id"
        ),
        json!("interrupted")
    );
    assert_eq!(
        status(
            &format!("run:thread:{thread_id}:ordinal:2"),
            "runs",
            "run_id"
        ),
        json!("cancelled")
    );
    let attempts = scalar(
        conn,
        &format!(
            "SELECT group_concat(status, ',') FROM (SELECT status FROM
             orchestration_v2_projection_run_attempts WHERE thread_id = '{thread_id}' ORDER BY run_id)"
        ),
    );
    assert_eq!(attempts, json!("interrupted,cancelled"));
    let nodes = scalar(
        conn,
        &format!(
            "SELECT group_concat(status, ',') FROM (SELECT status FROM
             orchestration_v2_projection_nodes WHERE thread_id = '{thread_id}' ORDER BY run_id)"
        ),
    );
    assert_eq!(nodes, json!("interrupted,cancelled"));
    let scopes = scalar(
        conn,
        &format!(
            "SELECT COUNT(*) FROM orchestration_v2_projection_checkpoint_scopes
             WHERE thread_id = '{thread_id}'"
        ),
    );
    assert!(
        scopes.as_i64().unwrap() >= 1,
        "a checkpoint scope row exists"
    );
    let provider_thread = scalar(
        conn,
        &format!(
            "SELECT provider_thread_id FROM orchestration_v2_projection_provider_threads
             WHERE thread_id = '{thread_id}'"
        ),
    );
    assert!(provider_thread.is_string(), "the provider thread projects");
    assert_eq!(
        scalar(
            conn,
            &format!(
                "SELECT json_extract(payload_json, '$.lastVisitedAt')
                 FROM orchestration_v2_projection_threads WHERE thread_id = '{thread_id}'"
            )
        ),
        json!("2026-01-01T00:01:03.000Z"),
        "the visit rewrote lastVisitedAt"
    );
}

/// `decide` -> `commit_command` -> projections -> the shell, for one thread's lifecycle: every
/// event the reducer plans (provider thread, attempt, node, checkpoint scope, visit) projects.
#[test]
fn a_thread_lifecycle_round_trips_through_reducer_sink_and_shell() {
    const T: &str = "thread-loop";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("statev2.sqlite");
    std::fs::copy(
        t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite"),
        &path,
    )
    .unwrap();
    let mut conn = Connection::open(&path).unwrap();
    let run = |ordinal: u32| format!("run:thread:{T}:ordinal:{ordinal}");
    let commands = lifecycle_commands(T);
    let mut types = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let now = format!("2026-01-01T00:01:0{index}.000Z");
        let state = load_state(&conn, T);
        // The reducer takes exactly as many allocator ids as it plans; find that count.
        let decision = (0..40)
            .flat_map(|events| (0..8).map(move |effects| (events, effects)))
            .find_map(|(events, effects)| {
                let ctx = ReducerContext {
                    now: now.clone(),
                    event_ids: (0..events).map(|n| format!("event:{index}:{n}")).collect(),
                    effect_ids: (0..effects)
                        .map(|n| format!("effect:{index}:{n}"))
                        .collect(),
                    provider_drivers: BTreeMap::from([("codex".to_owned(), "codex".to_owned())]),
                    workspace_cwd: Some("/work".to_owned()),
                };
                decide(&state, command, &ctx).ok()
            })
            .unwrap_or_else(|| panic!("case {index} {command}: the reducer refused it"));
        types.extend(decision.events.iter().map(|event| event["type"].clone()));
        let outcome = commit_command(
            &mut conn,
            &CommitCommandInput {
                command_id: command["commandId"].as_str().unwrap().to_owned(),
                thread_id: T.to_owned(),
                command_type: command["type"].as_str().unwrap().to_owned(),
                accepted_at: now.clone(),
                events: decision.events.clone(),
                effects: stored_effects(&decision.effects),
            },
            &now,
        )
        .unwrap_or_else(|error| panic!("case {index} {command}: {error} ({})", error.tag()));
        assert!(outcome.committed, "case {index} commits");
    }
    for kind in [
        "provider-thread.updated",
        "run-attempt.created",
        "run-attempt.updated",
        "node.updated",
        "checkpoint-scope.created",
        "thread.visit-recorded",
    ] {
        assert!(types.contains(&json!(kind)), "the loop emitted {kind}");
    }

    assert_projected_rows(&conn, T);

    let shell = t3_sqlite::queries::shell::read_shell_snapshot(
        &conn,
        t3_sqlite::queries::shell::ShellLocation::Active,
    )
    .unwrap();
    let thread = shell["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["id"] == json!(T))
        .unwrap_or_else(|| panic!("the shell lists {T}: {shell:?}"));
    // Run 2 never started and was cancelled before interrupted run 1 completed; run 1 is not
    // silent, so TS presentedShellRunId skips run 2 (as in the queued_cancelled_while_active
    // transcript) and the thread presents run 1.
    assert_eq!(thread["latestRunId"], json!(run(1)), "shell {thread}");
    assert_eq!(thread["status"], json!("interrupted"), "shell {thread}");
    assert_eq!(thread["activeRunId"], Value::Null, "shell {thread}");
    // The user message plus the interrupt request and result items of run 1.
    assert_eq!(thread["itemCount"], json!(3), "shell {thread}");
    assert_eq!(
        thread["lastVisitedAt"],
        json!("2026-01-01T00:01:03.000Z"),
        "shell {thread}"
    );
}
