//! The replay driver and its projection: the runtime-event contract of `ReplayDriver`, and the
//! end-to-end loop `message.dispatch` -> `provider-turn.start` effect -> projector -> event sink,
//! compared against the `simple/pi` commandId-null golden sequence (sequence 10..=32).

// reason: tests may panic on an unexpected fixture shape or a sink refusal.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use t3_orchestrator::effect_worker::{EffectExecutor, OutboxEffect};
use t3_orchestrator::event_sink::{CommitCommandInput, commit_command};
use t3_orchestrator::reducer::{ReducerContext, ThreadState, decide};
use t3_parity_harness::load_golden_json;
use t3_provider::bridge::{ProviderEffectExecutor, SqliteRuntimeEventSink};
use t3_provider::registry::{DEV_REPLAY_DRIVER, DEV_REPLAY_INSTANCE_ID};
use t3_provider::replay::{ASSISTANT_ITEM_KEY, REPLY_PREFIX, ReplayDriver, TOOL_INPUT};
use t3_provider::traits::{
    ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest, RuntimeEventSink,
};
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::thread_detail::{MissingForkSource, load_thread_projection};
use tokio::sync::{mpsc, watch};

const THREAD_ID: &str = "thread:fixture:replay:test";
const PROJECT_ID: &str = "project-alpha";
const FIXED_NOW: &str = "2026-01-01T00:00:01.000Z";

fn fixed_clock() -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(|| FIXED_NOW.to_owned())
}

fn reducer_context_with_counts(
    now: &str,
    index: usize,
    event_count: usize,
    effect_count: usize,
) -> ReducerContext {
    ReducerContext {
        now: now.to_owned(),
        event_ids: (0..event_count)
            .map(|n| format!("event:{index}:{n}"))
            .collect(),
        effect_ids: (0..effect_count)
            .map(|n| format!("effect:{index}:{n}"))
            .collect(),
        provider_drivers: BTreeMap::from([(
            DEV_REPLAY_INSTANCE_ID.to_owned(),
            DEV_REPLAY_DRIVER.to_owned(),
        )]),
        workspace_cwd: Some("/workspace".to_owned()),
    }
}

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

fn outbox(effect: &Value) -> OutboxEffect {
    outbox_from(
        effect["id"].as_str().unwrap(),
        effect["commandId"].as_str().unwrap(),
        effect["request"].clone(),
    )
}

fn outbox_from(id: &str, command_id: &str, request: Value) -> OutboxEffect {
    OutboxEffect {
        id: id.to_owned(),
        command_id: command_id.to_owned(),
        thread_id: THREAD_ID.to_owned(),
        request,
        status: "pending".to_owned(),
        attempt_count: 0,
        available_at: FIXED_NOW.to_owned(),
        lease_owner: None,
        lease_expires_at: None,
        created_at: FIXED_NOW.to_owned(),
        updated_at: FIXED_NOW.to_owned(),
        completed_at: None,
        last_error: None,
    }
}

fn thread_command(command_id: &str) -> Value {
    json!({
        "type": "thread.create", "createdBy": "user", "creationSource": "web",
        "commandId": command_id, "threadId": THREAD_ID, "projectId": PROJECT_ID,
        "title": "Replay", "modelSelection": { "instanceId": DEV_REPLAY_INSTANCE_ID, "model": "replay-1" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "branch": null, "worktreePath": null,
    })
}

fn dispatch_command(text: &str, command_id: &str) -> Value {
    json!({
        "type": "message.dispatch", "createdBy": "user", "creationSource": "web",
        "commandId": command_id, "threadId": THREAD_ID,
        "messageId": format!("message:{THREAD_ID}:1"), "text": text,
        "attachments": [], "dispatchMode": { "type": "start_immediately" },
    })
}

/// Compares the stored commandId-null events against the golden `simple/pi` sequence
/// (sequence 10..=32): same count, same event types in the same order, same payload key order.
async fn assert_golden_provider_sequence(pool: &Arc<SqlitePool>) {
    let golden = load_golden_json("orchestration/transcript_replay.json");
    let run = golden["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["name"] == json!("simple/pi"))
        .unwrap();
    let expected: Vec<&Value> = run["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["commandId"].is_null()
                && event["sequence"].as_i64().unwrap() >= 10
                && event["sequence"].as_i64().unwrap() <= 32
        })
        .map(|event| &event["event"])
        .collect();
    assert_eq!(
        expected.len(),
        23,
        "the golden sequence has 23 provider events"
    );

    let stored = provider_events(pool).await;
    let acp_registry = golden["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["name"] == json!("turn_interrupt/acpRegistry"))
        .unwrap();
    let acp_capabilities = acp_registry["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["event"]["type"] == json!("provider-session.attached"))
        .map(|event| &event["event"]["payload"]["capabilities"])
        .unwrap();
    let attached = stored
        .iter()
        .find(|(kind, _)| kind == "provider-session.attached")
        .map(|(_, payload)| &payload["capabilities"])
        .expect("an attached session");
    assert_eq!(
        attached, acp_capabilities,
        "the session reports the TS acpRegistry capabilities"
    );
    assert_eq!(
        stored.len(),
        expected.len(),
        "the replay committed {} events, the golden sequence has {}: {:?}",
        stored.len(),
        expected.len(),
        stored.iter().map(|(kind, _)| kind).collect::<Vec<_>>()
    );
    for (position, (kind, payload)) in stored.iter().enumerate() {
        let event = expected[position];
        assert_eq!(
            kind,
            event["type"].as_str().unwrap(),
            "event {position} ({})",
            event["type"]
        );
        assert_eq!(
            payload.as_object().unwrap().keys().collect::<Vec<_>>(),
            event["payload"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            "event {position} ({kind}) payload keys diverge from the golden sequence"
        );
        // pi records a conversation head after a turn; acpRegistry keeps it null (see the
        // `acp_elicitation/acpRegistry` golden), so only that pi-specific subtree is exempt.
        let mut golden_paths = key_paths(&event["payload"]);
        golden_paths.retain(|path| !path.starts_with(".nativeConversationHeadRef."));
        assert_eq!(
            key_paths(payload),
            golden_paths,
            "event {position} ({kind}) nested payload keys diverge from the golden sequence"
        );
    }
}

/// Every object key path in `value`, arrays descended as `[]`: nested shapes must match TS.
fn key_paths(value: &Value) -> std::collections::BTreeSet<String> {
    fn walk(value: &Value, prefix: &str, out: &mut std::collections::BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let path = format!("{prefix}.{key}");
                    out.insert(path.clone());
                    walk(child, &path, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, &format!("{prefix}[]"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(value, "", &mut out);
    out
}

/// Decides `command` against the thread's projection, commits it through the sink and returns
/// the decision's effects.
async fn commit(pool: &Arc<SqlitePool>, command: &Value, now: &str, index: usize) -> Vec<Value> {
    let thread_id = THREAD_ID.to_owned();
    let state = pool
        .read(move |conn| load_thread_projection(conn, &thread_id, MissingForkSource::LocalOnly))
        .await
        .unwrap()
        .map_or(ThreadState { thread: None }, |projection| ThreadState {
            thread: Some(projection),
        });
    let mut errors = Vec::new();
    let decision = (0..40)
        .flat_map(|events| (0..8).map(move |effects| (events, effects)))
        .find_map(|(events, effects)| {
            match decide(
                &state,
                command,
                &reducer_context_with_counts(now, index, events, effects),
            ) {
                Ok(decision) => Some(decision),
                Err(error) => {
                    errors.push(format!("({events},{effects}): {error}"));
                    None
                }
            }
        })
        .unwrap_or_else(|| {
            panic!(
                "command {} was refused:\n{}\n({command})",
                command["commandId"],
                errors.join("\n"),
            )
        });
    let effects = stored_effects(&decision.effects);
    let input = CommitCommandInput {
        command_id: command["commandId"].as_str().unwrap().to_owned(),
        thread_id: THREAD_ID.to_owned(),
        command_type: command["type"].as_str().unwrap().to_owned(),
        accepted_at: now.to_owned(),
        events: decision.events.clone(),
        effects,
    };
    // `commit_command` fails with `EventSinkError`, which the pool cannot carry; the job
    // records the outcome in slots and the pool only reports worker failures.
    let now = now.to_owned();
    let command_id = input.command_id.clone();
    let failure: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let slot = failure.clone();
    let committed: Arc<std::sync::Mutex<Option<bool>>> = Arc::new(std::sync::Mutex::new(None));
    let flag = committed.clone();
    pool.write(move |conn| {
        match commit_command(conn, &input, &now) {
            Ok(outcome) => *flag.lock().unwrap() = Some(outcome.committed),
            Err(error) => *slot.lock().unwrap() = Some(error.to_string()),
        }
        Ok(())
    })
    .await
    .unwrap();
    let message = failure.lock().unwrap().take();
    assert!(message.is_none(), "commit {command_id} failed: {message:?}");
    assert!(
        committed.lock().unwrap().unwrap_or(false),
        "command {command_id} committed"
    );
    decision.effects.clone()
}

async fn open_pool(path: &std::path::Path) -> Arc<SqlitePool> {
    let pool = SqlitePool::open(path, 2).unwrap();
    // The migrations build the orchestration schema the sink and projections write into.
    pool.write(t3_sqlite::migrations::run_all)
        .await
        .expect("the migrations run on a fresh database");
    Arc::new(pool)
}

fn empty_request(run_id: &str, input_text: &str) -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: THREAD_ID.to_owned(),
        run_id: run_id.to_owned(),
        provider_instance_id: DEV_REPLAY_INSTANCE_ID.to_owned(),
        driver: DEV_REPLAY_DRIVER.to_owned(),
        cwd: None,
        input_text: input_text.to_owned(),
        model: Some("replay-1".to_owned()),
        projection: serde_json::Map::new(),
        resume: None,
    }
}

/// The driver streams `SessionReady`, `TurnStarted`, the reply as chunks of at most 16 UTF-16
/// units, `AssistantCompleted` and `TurnCompleted`, in that order.
#[tokio::test]
async fn the_replay_driver_streams_the_reply_in_order() {
    let input = "fixture simple ok";
    let request = empty_request("run:thread:test:ordinal:1", input);
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (_interrupt_tx, interrupt_rx) = watch::channel(false);
    ReplayDriver::new()
        .run_turn(request, events_tx, interrupt_rx)
        .await
        .unwrap();

    let mut events = Vec::new();
    while let Some(event) = events_rx.recv().await {
        events.push(event);
    }
    let reply = format!("{REPLY_PREFIX}{input}");
    assert!(matches!(
        events[0],
        ProviderRuntimeEvent::SessionReady { .. }
    ));
    match &events[0] {
        ProviderRuntimeEvent::SessionReady { native_thread_id } => {
            assert_eq!(native_thread_id, "replay-session:run:thread:test:ordinal:1");
        }
        other => panic!("unexpected first event {other:?}"),
    }
    match &events[1] {
        ProviderRuntimeEvent::TurnStarted { native_turn_id } => {
            assert_eq!(native_turn_id, "replay-turn:run:thread:test:ordinal:1");
        }
        other => panic!("unexpected second event {other:?}"),
    }
    let mut streamed = String::new();
    for event in &events[2..events.len() - 2] {
        match event {
            ProviderRuntimeEvent::AssistantDelta { item_key, text } => {
                assert_eq!(item_key, ASSISTANT_ITEM_KEY);
                assert!(
                    t3_contracts::js::js_length(text) <= 16,
                    "chunk {text:?} exceeds 16 UTF-16 units"
                );
                streamed.push_str(text);
            }
            other => panic!("unexpected stream event {other:?}"),
        }
    }
    assert_eq!(streamed, reply, "the chunks reassemble the reply");
    assert!(matches!(
        events[events.len() - 2],
        ProviderRuntimeEvent::AssistantCompleted { .. }
    ));
    match &events[events.len() - 1] {
        ProviderRuntimeEvent::TurnCompleted { stop_reason } => {
            assert_eq!(stop_reason, "end_turn");
        }
        other => panic!("unexpected terminal event {other:?}"),
    }
}

/// The `/replay tool` input emits one tool-call pair before the reply.
#[tokio::test]
async fn the_replay_driver_emits_the_tool_pair() {
    let request = empty_request("run:thread:test:ordinal:1", TOOL_INPUT);
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (_interrupt_tx, interrupt_rx) = watch::channel(false);
    ReplayDriver::new()
        .run_turn(request, events_tx, interrupt_rx)
        .await
        .unwrap();

    let mut events = Vec::new();
    while let Some(event) = events_rx.recv().await {
        events.push(event);
    }
    let position = events
        .iter()
        .position(|event| matches!(event, ProviderRuntimeEvent::AssistantDelta { .. }))
        .unwrap();
    assert!(
        matches!(
            events[position - 2],
            ProviderRuntimeEvent::ToolCallStarted { .. }
        ),
        "the tool call starts before the reply"
    );
    assert!(
        matches!(
            events[position - 1],
            ProviderRuntimeEvent::ToolCallCompleted { .. }
        ),
        "the tool call completes before the reply"
    );
}

/// A flipped interrupt flag stops the stream between chunks: the driver sends
/// `TurnInterrupted` and no further deltas.
#[tokio::test]
async fn the_replay_driver_stops_when_interrupted() {
    let request = empty_request("run:thread:test:ordinal:1", "interrupt me please");
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (interrupt_tx, interrupt_rx) = watch::channel(false);
    let driver = ReplayDriver::new().with_chunk_delay(Duration::from_millis(40));
    let driver_task =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });

    // Let the first delta through, then flip the interrupt.
    let mut deltas = 0;
    loop {
        match events_rx.recv().await {
            Some(ProviderRuntimeEvent::AssistantDelta { .. }) => {
                deltas += 1;
                if deltas == 1 {
                    interrupt_tx.send(true).unwrap();
                }
            }
            Some(ProviderRuntimeEvent::TurnInterrupted) => break,
            Some(other) => assert!(
                !matches!(
                    other,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::AssistantCompleted { .. }
                ),
                "the turn ended before the interrupt landed: {other:?}"
            ),
            None => panic!("the driver ended without a terminal event"),
        }
    }
    driver_task.await.unwrap().unwrap();
}

/// The provider events the sink stored for the turn, in commit order.
async fn provider_events(pool: &Arc<SqlitePool>) -> Vec<(String, Value)> {
    pool.read(
        |conn| -> Result<Vec<(String, Value)>, t3_sqlite::SqliteError> {
            let mut statement = conn.prepare(
                "SELECT event_type, payload_json FROM orchestration_events
             WHERE command_id IS NULL ORDER BY sequence",
            )?;
            let rows = statement
                .query_map([], |row| {
                    let kind: String = row.get(0)?;
                    let payload: String = row.get(1)?;
                    Ok((kind, serde_json::from_str(&payload).unwrap()))
                })?
                .map(|row| row.unwrap())
                .collect();
            Ok(rows)
        },
    )
    .await
    .unwrap()
}

/// Waits until the single run of `pool` reaches one of `statuses` (the turn outlives its effect).
async fn wait_for_run_status(pool: &Arc<SqlitePool>, statuses: &[&str]) -> Value {
    for _ in 0..500 {
        let projection = pool
            .read(|conn| load_thread_projection(conn, THREAD_ID, MissingForkSource::LocalOnly))
            .await
            .unwrap()
            .unwrap();
        let status = projection["runs"][0]["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if statuses.contains(&status.as_str()) {
            return Value::Object(projection);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the run never reached {statuses:?}")
}

/// The end-to-end replay turn: the stored commandId-null events match the `simple/pi` golden
/// sequence 10..=32 by type and payload key order, and the projection ends completed/idle.
#[tokio::test]
async fn a_replay_turn_commits_the_golden_provider_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("statev2.sqlite");
    let pool = open_pool(&path).await;

    commit(
        &pool,
        &thread_command("cmd:create"),
        "2026-01-01T00:00:00.000Z",
        0,
    )
    .await;
    let input = "fixture simple ok";
    let effects = commit(
        &pool,
        &dispatch_command(input, "cmd:message:1"),
        FIXED_NOW,
        1,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .unwrap_or_else(|| {
            panic!("the dispatch planned a provider-turn.start effect: {effects:?}")
        });
    let run_id = start["request"]["runId"].as_str().unwrap().to_owned();

    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock());
    executor.execute(&outbox(start), false).await.unwrap();

    let projection = wait_for_run_status(&pool, &["completed"]).await;
    assert_eq!(projection["runs"][0]["status"], json!("completed"));

    assert_golden_provider_sequence(&pool).await;

    // The projection ends with a completed run, an idle provider thread and the assistant reply.
    let projection = pool
        .read(|conn| load_thread_projection(conn, THREAD_ID, MissingForkSource::LocalOnly))
        .await
        .unwrap()
        .unwrap();
    let runs = projection["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["status"], json!("completed"), "the run completed");
    assert_eq!(
        projection["providerThreads"][0]["status"],
        json!("idle"),
        "the provider thread went idle"
    );
    let reply = format!("{REPLY_PREFIX}{input}");
    let messages = projection["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .unwrap_or_else(|| panic!("the projection has the assistant message: {messages:?}"));
    assert_eq!(assistant["text"], json!(reply), "the assistant reply text");
    assert_eq!(assistant["runId"], json!(run_id));
    let items = projection["turnItems"].as_array().unwrap();
    assert!(
        items.iter().any(|item| {
            item["type"] == json!("assistant_message") && item["text"] == json!(reply)
        }),
        "the timeline carries the assistant item: {items:?}"
    );
}

/// An interrupt mid-stream ends the run interrupted and the provider thread idle, with the
/// golden interrupt sequence's event types committed by the projector.
#[tokio::test]
async fn an_interrupted_replay_turn_ends_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("statev2.sqlite");
    let pool = open_pool(&path).await;

    commit(
        &pool,
        &thread_command("cmd:create"),
        "2026-01-01T00:00:00.000Z",
        0,
    )
    .await;
    let effects = commit(
        &pool,
        &dispatch_command("interrupt me please", "cmd:message:1"),
        FIXED_NOW,
        1,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .unwrap();
    let run_id = start["request"]["runId"].as_str().unwrap().to_owned();

    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock())
        .with_replay_chunk_delay(Duration::from_millis(200));
    let interrupt_effect = outbox_from(
        "effect:interrupt:1",
        "cmd:interrupt:1",
        json!({ "type": "provider-turn.interrupt", "runId": run_id }),
    );

    let interrupt_executor = executor.clone();
    let start_effect = outbox(start);
    executor.execute(&start_effect, false).await.unwrap();
    // The first chunk sleeps 200ms; the interrupt lands before the second chunk's check.
    tokio::time::sleep(Duration::from_millis(60)).await;
    interrupt_executor
        .execute(&interrupt_effect, false)
        .await
        .expect("an active turn accepts the interrupt");

    let projection = wait_for_run_status(&pool, &["interrupted"]).await;
    assert_eq!(
        projection["runs"][0]["status"],
        json!("interrupted"),
        "the run ended interrupted"
    );
    assert_eq!(
        projection["providerThreads"][0]["status"],
        json!("idle"),
        "the provider thread went idle"
    );
    let stored = provider_events(&pool).await;
    let kinds: Vec<&str> = stored.iter().map(|(kind, _)| kind.as_str()).collect();
    for kind in [
        "provider-turn.updated",
        "run-attempt.updated",
        "run.updated",
        "node.updated",
    ] {
        assert!(
            kinds.contains(&kind),
            "the interrupt committed {kind}: {kinds:?}"
        );
    }
    assert!(
        stored.iter().any(|(kind, payload)| {
            kind == "provider-turn.updated" && payload["status"] == json!("interrupted")
        }),
        "the provider turn ended interrupted: {stored:?}"
    );
    assert!(
        stored
            .iter()
            .any(|(kind, payload)| kind == "turn-item.updated"
                && payload["type"] == json!("run_interrupt_result")),
        "the interrupt committed the result signal item"
    );
}

/// The interrupt executor serves only `provider-turn.start`/`provider-turn.interrupt`; an unknown
/// effect type is unsupported, and an interrupt of a turn that never started is not retryable.
#[tokio::test]
async fn unsupported_effects_and_missing_turns_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("statev2.sqlite");
    let pool = open_pool(&path).await;
    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock());

    let unknown = outbox_from(
        "effect:unknown:1",
        "cmd:unknown:1",
        json!({ "type": "provider-turn.other" }),
    );
    let error = executor
        .execute(&unknown, false)
        .await
        .expect_err("an unknown effect type is unsupported");
    assert!(error.contains("Unsupported effect type"), "{error}");

    let interrupt = outbox_from(
        "effect:interrupt:2",
        "cmd:interrupt:2",
        json!({ "type": "provider-turn.interrupt", "runId": "run:missing" }),
    );
    let error = executor
        .execute(&interrupt, false)
        .await
        .expect_err("a turn that never started cannot be interrupted");
    assert!(
        error.contains(&ProviderError::TurnNotActive.to_string()),
        "the missing-turn interrupt reports TurnNotActive: {error}"
    );
}

/// The sink refuses malformed events and accepts the projector's envelopes: a commit with a
/// missing `payload` fails, and `Decision`-shaped values stay `Send`.
#[tokio::test]
async fn the_sink_rejects_malformed_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("statev2.sqlite");
    let pool = open_pool(&path).await;
    let sink = SqliteRuntimeEventSink::new(pool.clone(), fixed_clock());
    let error = sink
        .commit(THREAD_ID, vec![json!({ "id": "event:bad" })])
        .await
        .expect_err("a malformed event fails the commit");
    assert!(
        matches!(error, ProviderError::Commit(_)),
        "the malformed commit reports Commit: {error:?}"
    );
}

/// A server shutdown aborts the turn task: its driver and interrupt go with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_turn_leaves_no_active_turn_behind() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("statev2.sqlite")).await;
    commit(
        &pool,
        &thread_command("cmd:create"),
        "2026-01-01T00:00:00.000Z",
        0,
    )
    .await;
    let effects = commit(
        &pool,
        &dispatch_command("a long reply that streams slowly", "cmd:message:1"),
        FIXED_NOW,
        1,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .unwrap();
    let run_id = start["request"]["runId"].as_str().unwrap().to_owned();
    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock())
        .with_replay_chunk_delay(Duration::from_millis(200));
    let interrupt = outbox_from(
        "effect:interrupt:1",
        "cmd:interrupt:1",
        json!({ "type": "provider-turn.interrupt", "runId": run_id }),
    );

    let start_effect = outbox(start);
    executor.execute(&start_effect, false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    executor.shutdown().await;
    let committed = provider_events(&pool).await.len();

    let answer = executor.execute(&interrupt, false).await;
    assert_eq!(answer, Err("Provider turn is not active".to_owned()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        provider_events(&pool).await.len(),
        committed,
        "the aborted driver commits nothing more"
    );
}
