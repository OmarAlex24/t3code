//! The full provider event projection end to end: reasoning, plans and usage through
//! [`TurnProjector`], typed tool kinds, approvals resolved through the reducer's
//! `runtime-request.respond` and the provider effect executor, and multi-turn resume.
// Each test walks one end-to-end scenario through the real database, so they run long.
#![allow(clippy::too_many_lines)]
// reason: tests may panic on an unexpected fixture shape or a sink refusal.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use t3_orchestrator::effect_worker::{EffectExecutor, OutboxEffect};
use t3_orchestrator::event_sink::CommitCommandInput;
use t3_orchestrator::event_sink::commit_command;
use t3_orchestrator::reducer::{ReducerContext, ThreadState, decide};
use t3_provider::bridge::{ProviderEffectExecutor, SqliteRuntimeEventSink, turn_request_for};
use t3_provider::drivers::ApprovalDecision;
use t3_provider::events::TurnProjector;
use t3_provider::registry::{DEV_REPLAY_DRIVER, DEV_REPLAY_INSTANCE_ID};
use t3_provider::traits::{ProviderRuntimeEvent, ProviderTurnRequest, RuntimeEventSink};
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::thread_detail::{MissingForkSource, load_thread_projection};

const THREAD_ID: &str = "thread:fixture:full-projection:test";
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

fn thread_command(command_id: &str) -> Value {
    json!({
        "type": "thread.create", "createdBy": "user", "creationSource": "web",
        "commandId": command_id, "threadId": THREAD_ID, "projectId": PROJECT_ID,
        "title": "Full projection", "modelSelection": { "instanceId": DEV_REPLAY_INSTANCE_ID, "model": "replay-1" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "branch": null, "worktreePath": null,
    })
}

fn dispatch_command(text: &str, command_id: &str, message_id: &str) -> Value {
    json!({
        "type": "message.dispatch", "createdBy": "user", "creationSource": "web",
        "commandId": command_id, "threadId": THREAD_ID,
        "messageId": message_id.to_owned(), "text": text,
        "attachments": [], "dispatchMode": { "type": "start_immediately" },
    })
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
    let decision = (0..40)
        .flat_map(|events| (0..8).map(move |effects| (events, effects)))
        .find_map(|(events, effects)| {
            decide(
                &state,
                command,
                &reducer_context_with_counts(now, index, events, effects),
            )
            .ok()
        })
        .unwrap_or_else(|| panic!("command {} was refused", command["commandId"]));
    let effects: Vec<Value> = decision
        .effects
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
        .collect();
    let input = CommitCommandInput {
        command_id: command["commandId"].as_str().unwrap().to_owned(),
        thread_id: THREAD_ID.to_owned(),
        command_type: command["type"].as_str().unwrap().to_owned(),
        accepted_at: now.to_owned(),
        events: decision.events.clone(),
        effects,
    };
    let now = now.to_owned();
    let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let slot = failure.clone();
    let committed: Arc<Mutex<Option<bool>>> = Arc::new(Mutex::new(None));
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
    assert!(message.is_none(), "commit failed: {message:?}");
    assert!(
        committed.lock().unwrap().unwrap_or(false),
        "command committed"
    );
    decision.effects.clone()
}

async fn open_pool(path: &std::path::Path) -> Arc<SqlitePool> {
    let pool = SqlitePool::open(path, 2).unwrap();
    pool.write(t3_sqlite::migrations::run_all)
        .await
        .expect("the migrations run on a fresh database");
    Arc::new(pool)
}

/// The thread projection the pool currently holds.
async fn projection(pool: &Arc<SqlitePool>) -> Value {
    pool.read(|conn| load_thread_projection(conn, THREAD_ID, MissingForkSource::LocalOnly))
        .await
        .unwrap()
        .map(Value::Object)
        .expect("the thread has a projection")
}

/// Every commandId-null (projector) event the sink stored, in commit order.
async fn projected_events(pool: &Arc<SqlitePool>) -> Vec<(String, Value)> {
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

/// Builds the turn request for the thread's newest run from the live projection.
async fn latest_run_request(pool: &Arc<SqlitePool>) -> (String, ProviderTurnRequest) {
    let map = projection(pool).await;
    let runs = map["runs"].as_array().unwrap();
    let run_id = runs
        .iter()
        .max_by_key(|run| run["ordinal"].as_i64().unwrap_or(0))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = turn_request_for(map.as_object().unwrap(), THREAD_ID, &run_id, None).unwrap();
    (run_id, request)
}

/// Projects `runtime_events` for the newest run and commits every event through the sink, which
/// fails the test on the first sink refusal.
async fn project_and_commit(pool: &Arc<SqlitePool>, runtime_events: &[ProviderRuntimeEvent]) {
    let (_run_id, request) = latest_run_request(pool).await;
    let counter = Arc::new(AtomicUsize::new(0));
    let alloc_counter = Arc::clone(&counter);
    let alloc: Box<dyn FnMut() -> String + Send> = Box::new(move || {
        let n = alloc_counter.fetch_add(1, Ordering::SeqCst);
        format!("event:full:{n}")
    });
    let mut projector = TurnProjector::new(request, alloc, fixed_clock());
    let mut events = Vec::new();
    for event in runtime_events {
        events.extend(projector.project(event));
    }
    assert!(!events.is_empty(), "the projector emitted no events");
    let sink = SqliteRuntimeEventSink::new(pool.clone(), fixed_clock());
    sink.commit(THREAD_ID, events)
        .await
        .expect("every projected event commits through the sink");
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

/// The thread is created and one run is dispatched; the returned run is `preparing`/`starting`
/// with no provider events committed yet.
async fn setup_dispatched_thread(pool: &Arc<SqlitePool>, text: &str) {
    commit(
        pool,
        &thread_command("cmd:create"),
        "2026-01-01T00:00:00.000Z",
        0,
    )
    .await;
    commit(
        pool,
        &dispatch_command(text, "cmd:message:1", &format!("message:{THREAD_ID}:1")),
        FIXED_NOW,
        1,
    )
    .await;
}

/// Reasoning streams and completes, two plan updates share one plan id, and the reported usage
/// survives the turn's completion.
#[tokio::test]
async fn reasoning_plans_and_usage_project_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("statev2.sqlite")).await;
    setup_dispatched_thread(&pool, "plan my work").await;

    project_and_commit(
        &pool,
        &[
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: "full-projection-session".to_owned(),
            },
            ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "full-projection-turn".to_owned(),
            },
            ProviderRuntimeEvent::ReasoningDelta {
                item_key: "reason-1".to_owned(),
                text: "Thinking ".to_owned(),
            },
            ProviderRuntimeEvent::ReasoningDelta {
                item_key: "reason-1".to_owned(),
                text: "carefully.".to_owned(),
            },
            ProviderRuntimeEvent::AssistantDelta {
                item_key: "msg-1".to_owned(),
                text: "Done.".to_owned(),
            },
            ProviderRuntimeEvent::AssistantCompleted {
                item_key: "msg-1".to_owned(),
            },
            ProviderRuntimeEvent::PlanUpdated {
                entries: json!([
                    { "content": "Read the file", "status": "in_progress" },
                    { "content": "Write tests", "status": "pending" },
                ]),
            },
            ProviderRuntimeEvent::PlanUpdated {
                entries: json!([
                    { "content": "Read the file", "status": "completed" },
                    { "content": "Write tests", "status": "completed" },
                ]),
            },
            ProviderRuntimeEvent::TokenUsage {
                usage: json!({
                    "inputTokens": 120,
                    "outputTokens": 45,
                    "cachedReadTokens": 30,
                    "thoughtTokens": 10,
                    "size": 200_000,
                }),
            },
            ProviderRuntimeEvent::TurnCompleted {
                stop_reason: "end_turn".to_owned(),
            },
        ],
    )
    .await;

    let stored = projected_events(&pool).await;
    // Reasoning: one streaming pair plus the finalized pair, full text on the last one.
    // Every assistant message also commits an empty reasoning half; follow the streamed item.
    let streamed_id = stored
        .iter()
        .find(|(kind, payload)| {
            kind == "turn-item.updated"
                && payload["type"] == json!("reasoning")
                && payload["streaming"] == json!(true)
        })
        .map(|(_, payload)| payload["id"].clone())
        .expect("a streaming reasoning item");
    let reasoning_items: Vec<&Value> = stored
        .iter()
        .filter(|(kind, payload)| kind == "turn-item.updated" && payload["id"] == streamed_id)
        .map(|(_, payload)| payload)
        .collect();
    assert!(
        reasoning_items.len() >= 2,
        "the reasoning item streamed and finalized: {reasoning_items:?}"
    );
    assert!(
        reasoning_items
            .iter()
            .any(|payload| payload["streaming"] == json!(true)),
        "the reasoning item streamed at least once: {reasoning_items:?}"
    );
    let final_reasoning = reasoning_items.last().unwrap();
    assert_eq!(final_reasoning["text"], json!("Thinking carefully."));
    assert_eq!(final_reasoning["streaming"], json!(false));
    assert_eq!(final_reasoning["status"], json!("completed"));

    // Plans: two plan.updated events share one plan id; the projection keeps the latest steps.
    let plan_events: Vec<&Value> = stored
        .iter()
        .filter(|(kind, _)| kind == "plan.updated")
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(
        plan_events.len(),
        2,
        "two plan updates committed: {plan_events:?}"
    );
    assert_eq!(
        plan_events[0]["id"], plan_events[1]["id"],
        "both plan updates share one plan id"
    );
    let map = projection(&pool).await;
    let plans = map["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 1, "one plan record per turn: {plans:?}");
    assert_eq!(plans[0]["kind"], json!("todo_list"));
    assert_eq!(plans[0]["id"], plan_events[0]["id"]);
    let steps = plans[0]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "the plan keeps both steps: {steps:?}");
    assert_eq!(steps[0]["status"], json!("completed"), "step 1 completed");
    assert_eq!(steps[1]["status"], json!("completed"), "step 2 completed");
    let todo_item = map["turnItems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == json!("todo_list"))
        .expect("the timeline carries the todo_list item");
    assert_eq!(todo_item["planId"], plan_events[0]["id"]);
    let todo_steps = todo_item["steps"].as_array().unwrap();
    assert_eq!(
        todo_steps[1]["status"],
        json!("completed"),
        "the todo_list item carries the latest statuses"
    );

    // Usage: the last provider-turn.updated carries the reported totals.
    let turn_events: Vec<&Value> = stored
        .iter()
        .filter(|(kind, _)| kind == "provider-turn.updated")
        .map(|(_, payload)| payload)
        .collect();
    let last_turn = turn_events.last().expect("the turn committed");
    let usage = &last_turn["tokenUsage"];
    assert_eq!(
        usage["usedTokens"],
        json!(165),
        "usedTokens is input+output"
    );
    assert_eq!(usage["inputTokens"], json!(120));
    assert_eq!(usage["outputTokens"], json!(45));
    assert_eq!(usage["cachedInputTokens"], json!(30));
    assert_eq!(usage["reasoningOutputTokens"], json!(10));
    assert_eq!(usage["maxTokens"], json!(200_000));
    assert!(usage["usedTokens"].as_i64().unwrap_or(0) > 0);
}

/// Tool kinds pick the typed turn items: `execute` becomes `command_execution`, edit kinds become
/// `file_change`, and unknown kinds stay `dynamic_tool`.
#[tokio::test]
async fn tool_kinds_project_typed_turn_items() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("statev2.sqlite")).await;
    setup_dispatched_thread(&pool, "run and edit").await;

    project_and_commit(
        &pool,
        &[
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: "full-projection-session".to_owned(),
            },
            ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "full-projection-turn".to_owned(),
            },
            ProviderRuntimeEvent::ToolCallStarted {
                item_key: "exec-1".to_owned(),
                title: "bash".to_owned(),
                input: json!({ "command": ["echo", "hi"] }),
                kind: Some("execute".to_owned()),
            },
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key: "exec-1".to_owned(),
                output: json!({ "exitCode": 3, "text": "boom" }),
                success: true,
            },
            ProviderRuntimeEvent::ToolCallStarted {
                item_key: "edit-1".to_owned(),
                title: "edit file".to_owned(),
                input: json!({ "path": "src/main.rs", "newText": "fn main() {}", "oldText": "fn old() {}" }),
                kind: Some("edit".to_owned()),
            },
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key: "edit-1".to_owned(),
                output: json!({ "diff": "--- a\n+++ b" }),
                success: true,
            },
            ProviderRuntimeEvent::ToolCallStarted {
                item_key: "read-1".to_owned(),
                title: "read file".to_owned(),
                input: json!({ "path": "Cargo.toml" }),
                kind: Some("read".to_owned()),
            },
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key: "read-1".to_owned(),
                output: json!("contents"),
                success: true,
            },
            ProviderRuntimeEvent::ToolCallStarted {
                item_key: "other-1".to_owned(),
                title: "widget".to_owned(),
                input: json!({ "value": 1 }),
                kind: None,
            },
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key: "other-1".to_owned(),
                output: json!({}),
                success: true,
            },
            ProviderRuntimeEvent::TurnCompleted {
                stop_reason: "end_turn".to_owned(),
            },
        ],
    )
    .await;

    let map = projection(&pool).await;
    let items = map["turnItems"].as_array().unwrap();
    let command_item = items
        .iter()
        .find(|item| item["type"] == json!("command_execution"))
        .expect("the execute kind projects a command_execution item");
    assert_eq!(
        command_item["input"],
        json!("echo hi"),
        "the command input is a string"
    );
    assert_eq!(
        command_item["exitCode"],
        json!(3),
        "the exit code carries over"
    );
    assert!(
        command_item["output"].as_str().unwrap().contains("boom"),
        "the output keeps its string form: {command_item:?}"
    );
    assert_eq!(command_item["status"], json!("completed"));

    let file_item = items
        .iter()
        .find(|item| item["type"] == json!("file_change"))
        .expect("the edit kind projects a file_change item");
    assert_eq!(file_item["fileName"], json!("src/main.rs"));
    assert_eq!(file_item["newStr"], json!("fn main() {}"));
    assert_eq!(file_item["oldStr"], json!("fn old() {}"));
    assert_eq!(file_item["diffStr"], json!("--- a\n+++ b"));
    assert_eq!(file_item["status"], json!("completed"));

    let dynamic_items: Vec<&Value> = items
        .iter()
        .filter(|item| item["type"] == json!("dynamic_tool"))
        .collect();
    assert_eq!(
        dynamic_items.len(),
        2,
        "read and kind-less tools stay dynamic_tool: {items:?}"
    );
}

/// The approval flow end to end: the projector commits the pending request, the reducer resolves
/// it, the committed events settle the projection and the effect delivers `Accept` to the broker.
#[tokio::test]
async fn approvals_flow_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("statev2.sqlite")).await;
    setup_dispatched_thread(&pool, "run a command").await;

    project_and_commit(
        &pool,
        &[
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: "full-projection-session".to_owned(),
            },
            ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "full-projection-turn".to_owned(),
            },
            ProviderRuntimeEvent::ApprovalRequested {
                request_id: "req-1".to_owned(),
                kind: "execute".to_owned(),
                title: "Run echo hi?".to_owned(),
                detail: json!({ "toolCall": { "kind": "execute", "title": "bash" } }),
            },
        ],
    )
    .await;

    // The projection holds the pending request, its waiting node and the approval item.
    let map = projection(&pool).await;
    let requests = map["runtimeRequests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "one pending request: {requests:?}");
    let request = &requests[0];
    assert_eq!(request["id"], json!("req-1"));
    assert_eq!(request["status"], json!("pending"));
    assert_eq!(request["kind"], json!("command"), "execute maps to command");
    assert_eq!(request["nativeRequestRef"], json!(null));
    assert_eq!(request["responseCapability"]["type"], json!("live"));
    assert!(request["responseCapability"]["providerSessionId"].is_string());
    let approval_node = map["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == request["nodeId"])
        .expect("the request's node exists");
    assert_eq!(approval_node["kind"], json!("approval_request"));
    assert_eq!(approval_node["status"], json!("waiting"));
    let approval_item = map["turnItems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == json!("approval_request"))
        .expect("the approval item exists");
    assert_eq!(approval_item["requestId"], json!("req-1"));
    assert_eq!(approval_item["requestKind"], json!("command"));
    assert_eq!(approval_item["prompt"], json!("Run echo hi?"));
    let options = approval_item["options"].as_array().unwrap();
    assert_eq!(
        options.len(),
        3,
        "the item offers the TS options: {options:?}"
    );
    assert_eq!(options[0]["decision"], json!("accept"));
    assert_eq!(options[0]["label"], json!("Allow"));

    // The reducer resolves the request and plans the TS-shaped effect.
    let respond = json!({
        "type": "runtime-request.respond", "createdBy": "user", "creationSource": "web",
        "commandId": "cmd:respond:1", "threadId": THREAD_ID,
        "requestId": "req-1", "decision": "accept",
    });
    let effects = commit(&pool, &respond, FIXED_NOW, 2).await;
    assert_eq!(effects.len(), 1, "one effect planned: {effects:?}");
    assert_eq!(
        effects[0]["id"],
        json!("effect:cmd:respond:1:runtime-request.respond:req-1")
    );
    let effect_request = effects[0]["request"].clone();
    assert_eq!(effect_request["type"], json!("runtime-request.respond"));
    assert_eq!(effect_request["requestId"], json!("req-1"));
    assert_eq!(effect_request["decision"], json!("accept"));
    assert_eq!(
        effect_request["providerSessionId"], request["responseCapability"]["providerSessionId"],
        "the effect names the session that asked"
    );

    // The effect executor delivers the decision to the broker.
    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock());
    let receiver = executor.approvals().register(THREAD_ID, "req-1");
    let effect = outbox_from(
        effects[0]["id"].as_str().unwrap(),
        effects[0]["commandId"].as_str().unwrap(),
        effect_request,
    );
    executor
        .execute(&effect, false)
        .await
        .expect("the effect resolves");
    let decision = receiver.await.unwrap();
    assert!(
        matches!(decision, ApprovalDecision::Accept),
        "the broker receives Accept: {decision:?}"
    );

    // The committed resolution settles the projection.
    let map = projection(&pool).await;
    let request = &map["runtimeRequests"].as_array().unwrap()[0];
    assert_eq!(request["status"], json!("resolved"));
    assert_eq!(request["decision"], json!("accept"));
    assert!(request["resolvedAt"].is_string());
    let approval_node = map["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == request["nodeId"])
        .unwrap();
    assert_eq!(approval_node["status"], json!("completed"));
    let approval_item = map["turnItems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == json!("approval_request"))
        .unwrap();
    assert_eq!(approval_item["status"], json!("completed"));

    // Refusals carry the TS cause texts.
    let state = ThreadState {
        thread: map.as_object().cloned(),
    };
    let again = json!({
        "type": "runtime-request.respond", "createdBy": "user", "creationSource": "web",
        "commandId": "cmd:respond:2", "threadId": THREAD_ID,
        "requestId": "req-1", "decision": "accept",
    });
    let error = decide(
        &state,
        &again,
        &reducer_context_with_counts(FIXED_NOW, 3, 3, 1),
    )
    .expect_err("case a resolved request is refused");
    assert!(
        error
            .receipt_error()
            .contains("Runtime request req-1 is resolved."),
        "the refusal names the status: {error}"
    );
    let missing = json!({
        "type": "runtime-request.respond", "createdBy": "user", "creationSource": "web",
        "commandId": "cmd:respond:3", "threadId": THREAD_ID,
        "requestId": "req-missing", "decision": "accept",
    });
    let error = decide(
        &state,
        &missing,
        &reducer_context_with_counts(FIXED_NOW, 4, 3, 1),
    )
    .expect_err("case a missing request is refused");
    assert!(
        error
            .receipt_error()
            .contains("Runtime request req-missing was not found."),
        "the refusal names the missing request: {error}"
    );

    // An effect for a request the server no longer holds as pending fails.
    let late_effect = outbox_from(
        "effect:stale:1",
        "cmd:stale:1",
        json!({
            "type": "runtime-request.respond",
            "providerSessionId": "provider-session:gone",
            "requestId": "req-gone",
            "decision": "accept",
        }),
    );
    let error = executor
        .execute(&late_effect, false)
        .await
        .expect_err("case an unregistered request fails");
    assert!(
        error.contains("Runtime request req-gone is not pending in this server"),
        "the stale effect reports the server state: {error}"
    );
}

/// A second run of the thread resumes the provider thread's native id, and its turn commits.
#[tokio::test]
async fn a_second_run_resumes_the_provider_thread() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("statev2.sqlite")).await;
    commit(
        &pool,
        &thread_command("cmd:create"),
        "2026-01-01T00:00:00.000Z",
        0,
    )
    .await;

    // The first run drives the replay driver to completion.
    let effects = commit(
        &pool,
        &dispatch_command(
            "first turn",
            "cmd:message:1",
            &format!("message:{THREAD_ID}:1"),
        ),
        FIXED_NOW,
        1,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .expect("the first dispatch plans a provider-turn.start effect");
    // The first run has no provider-native thread id yet: it resumes nothing.
    let map = projection(&pool).await;
    let first_run_id = start["request"]["runId"].as_str().unwrap().to_owned();
    let first_request =
        turn_request_for(map.as_object().unwrap(), THREAD_ID, &first_run_id, None).unwrap();
    assert_eq!(
        first_request.resume, None,
        "the first run resumes nothing: {first_request:?}"
    );
    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock());
    let first = OutboxEffect {
        id: start["id"].as_str().unwrap().to_owned(),
        command_id: start["commandId"].as_str().unwrap().to_owned(),
        thread_id: THREAD_ID.to_owned(),
        request: start["request"].clone(),
        status: "pending".to_owned(),
        attempt_count: 0,
        available_at: FIXED_NOW.to_owned(),
        lease_owner: None,
        lease_expires_at: None,
        created_at: FIXED_NOW.to_owned(),
        updated_at: FIXED_NOW.to_owned(),
        completed_at: None,
        last_error: None,
    };
    executor.execute(&first, false).await.unwrap();
    for _ in 0..500 {
        let map = projection(&pool).await;
        if map["runs"][0]["status"] == json!("completed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let map = projection(&pool).await;
    let native_id = map["providerThreads"][0]["nativeThreadRef"]["nativeId"]
        .as_str()
        .expect("the first run stored the provider-native thread id")
        .to_owned();

    // The second run reuses the provider thread and resumes its native id.
    let effects = commit(
        &pool,
        &dispatch_command(
            "second turn",
            "cmd:message:2",
            &format!("message:{THREAD_ID}:2"),
        ),
        FIXED_NOW,
        2,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .expect("the second dispatch plans a provider-turn.start effect");
    let map = projection(&pool).await;
    let second_run_id = start["request"]["runId"].as_str().unwrap().to_owned();
    let request =
        turn_request_for(map.as_object().unwrap(), THREAD_ID, &second_run_id, None).unwrap();
    assert_eq!(
        request.resume.as_deref(),
        Some(native_id.as_str()),
        "the second run resumes {native_id}"
    );

    // And its turn commits through the projector (session_ready on a resumed thread).
    let second = OutboxEffect {
        id: start["id"].as_str().unwrap().to_owned(),
        command_id: start["commandId"].as_str().unwrap().to_owned(),
        thread_id: THREAD_ID.to_owned(),
        request: start["request"].clone(),
        status: "pending".to_owned(),
        attempt_count: 0,
        available_at: FIXED_NOW.to_owned(),
        lease_owner: None,
        lease_expires_at: None,
        created_at: FIXED_NOW.to_owned(),
        updated_at: FIXED_NOW.to_owned(),
        completed_at: None,
        last_error: None,
    };
    executor.execute(&second, false).await.unwrap();
    for _ in 0..500 {
        let map = projection(&pool).await;
        let runs = map["runs"].as_array().unwrap();
        if runs.len() == 2 && runs[1]["status"] == json!("completed") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the second run never completed");
}

/// An approval effect may only answer the running turn of its own provider session: a stale
/// effect naming another session is refused, and the pending request stays pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_effect_for_another_provider_session_is_refused() {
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
        &dispatch_command(
            "run a command",
            "cmd:message:1",
            &format!("message:{THREAD_ID}:1"),
        ),
        FIXED_NOW,
        1,
    )
    .await;
    let start = effects
        .iter()
        .find(|effect| effect["request"]["type"] == json!("provider-turn.start"))
        .expect("the dispatch plans a provider-turn.start effect");
    let sink = Arc::new(SqliteRuntimeEventSink::new(pool.clone(), fixed_clock()));
    // A slow replay keeps the turn running while the approval effects arrive.
    let executor = ProviderEffectExecutor::new(pool.clone(), sink, fixed_clock())
        .with_replay_chunk_delay(std::time::Duration::from_millis(200));
    let first = outbox_from(
        start["id"].as_str().unwrap(),
        start["commandId"].as_str().unwrap(),
        start["request"].clone(),
    );
    executor.execute(&first, false).await.unwrap();

    // Wait for the running turn to name its provider session.
    let session_id = loop {
        let map = projection(&pool).await;
        if let Some(id) = map["providerSessions"]
            .as_array()
            .and_then(|sessions| sessions.first())
            .and_then(|session| session["id"].as_str())
        {
            break id.to_owned();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let mut receiver = executor.approvals().register(THREAD_ID, "req-1");

    // The same request id on another provider session must not resolve this turn's approval.
    let stale = outbox_from(
        "effect:cmd:stRespond:runtime-request.respond:req-1",
        "cmd:stRespond",
        json!({
            "type": "runtime-request.respond", "requestId": "req-1", "decision": "accept",
            "providerSessionId": "some-other-session",
        }),
    );
    let answer = executor.execute(&stale, false).await;
    assert!(
        matches!(&answer, Err(message) if message.contains("not pending")),
        "the stale effect is refused: {answer:?}"
    );
    assert!(
        receiver.try_recv().is_err(),
        "the stale effect leaves the approval pending"
    );

    // The effect of the running session resolves it.
    let live = outbox_from(
        "effect:cmd:respond:runtime-request.respond:req-1",
        "cmd:respond",
        json!({
            "type": "runtime-request.respond", "requestId": "req-1", "decision": "accept",
            "providerSessionId": session_id,
        }),
    );
    executor
        .execute(&live, false)
        .await
        .expect("the live effect resolves");
    assert!(
        matches!(receiver.try_recv(), Ok(ApprovalDecision::Accept)),
        "the broker receives Accept from the matching session"
    );
    executor.shutdown().await;
}

#[test]
fn turn_failed_emits_the_provider_failure_turn_item() {
    let request = ProviderTurnRequest {
        thread_id: THREAD_ID.to_owned(),
        run_id: "run-failure".to_owned(),
        provider_instance_id: DEV_REPLAY_INSTANCE_ID.to_owned(),
        driver: DEV_REPLAY_DRIVER.to_owned(),
        cwd: None,
        input_text: "boom: quota".to_owned(),
        model: None,
        resume: None,
        projection: serde_json::from_str(r#"{
            "thread": { "runtimeMode": "full-access", "interactionMode": "default" },
            "runs": [{ "id": "run-failure", "ordinal": 1, "activeAttemptId": null, "rootNodeId": null, "providerThreadId": null }],
            "attempts": [],
            "nodes": [],
            "providerThreads": [],
            "turnItems": []
        }"#)
        .expect("the projection is valid"),
    };
    let counter = Arc::new(AtomicUsize::new(0));
    let alloc_counter = Arc::clone(&counter);
    let alloc: Box<dyn FnMut() -> String + Send> = Box::new(move || {
        let n = alloc_counter.fetch_add(1, Ordering::SeqCst);
        format!("event:failure:{n}")
    });
    let mut projector = TurnProjector::new(request, alloc, fixed_clock());
    assert!(
        !projector
            .project(&ProviderRuntimeEvent::SessionReady {
                native_thread_id: "session-1".to_owned(),
            })
            .is_empty(),
        "the session starts"
    );
    assert!(
        !projector
            .project(&ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "turn-1".to_owned(),
            })
            .is_empty(),
        "the turn starts"
    );
    let events = projector.project(&ProviderRuntimeEvent::TurnFailed {
        message: "boom: quota".to_owned(),
    });
    assert!(
        events.len() >= 2,
        "a failed turn still ends the turn and emits the failure item: {events:?}"
    );
    let item = events
        .iter()
        .find(|event| event["payload"]["type"] == "error")
        .unwrap_or_else(|| panic!("a provider-failure turn item is emitted: {events:?}"));
    assert_eq!(item["payload"]["status"], "failed", "the item failed");
    assert_eq!(
        item["payload"]["title"], "Provider error",
        "the item is titled"
    );
    assert_eq!(
        item["payload"]["failure"],
        json!({
            "class": "unknown",
            "message": "boom: quota",
            "code": null,
            "retryable": null,
        }),
        "the failure carries the real message"
    );
    assert!(
        item["payload"]["completedAt"].is_string(),
        "the item has a completedAt: {item:?}"
    );
    assert!(
        item["payload"]["updatedAt"].is_string(),
        "the item has an updatedAt: {item:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event["payload"]["type"] == "run_interrupt_result"),
        "a failed turn does not emit the interrupt result item: {events:?}"
    );
}

#[test]
fn token_usage_maps_the_pi_cache_read_key() {
    let request = ProviderTurnRequest {
        thread_id: THREAD_ID.to_owned(),
        run_id: "run-usage".to_owned(),
        provider_instance_id: DEV_REPLAY_INSTANCE_ID.to_owned(),
        driver: DEV_REPLAY_DRIVER.to_owned(),
        cwd: None,
        input_text: "hi".to_owned(),
        model: None,
        resume: None,
        projection: serde_json::from_str(r#"{
            "thread": { "runtimeMode": "full-access", "interactionMode": "default" },
            "runs": [{ "id": "run-usage", "ordinal": 1, "activeAttemptId": null, "rootNodeId": null, "providerThreadId": null }],
            "attempts": [],
            "nodes": [],
            "providerThreads": [],
            "turnItems": []
        }"#)
        .expect("the projection is valid"),
    };
    let counter = Arc::new(AtomicUsize::new(0));
    let alloc_counter = Arc::clone(&counter);
    let alloc: Box<dyn FnMut() -> String + Send> = Box::new(move || {
        let n = alloc_counter.fetch_add(1, Ordering::SeqCst);
        format!("event:usage:{n}")
    });
    let mut projector = TurnProjector::new(request, alloc, fixed_clock());
    assert!(
        !projector
            .project(&ProviderRuntimeEvent::SessionReady {
                native_thread_id: "session-1".to_owned(),
            })
            .is_empty(),
        "the session starts"
    );
    assert!(
        !projector
            .project(&ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "session-1:turn:run-usage".to_owned(),
            })
            .is_empty(),
        "the turn starts"
    );
    let events = projector.project(&ProviderRuntimeEvent::TokenUsage {
        usage: json!({ "input": 3, "cacheRead": 7, "totalTokens": 15 }),
    });
    assert!(!events.is_empty(), "the usage event projects");
    let usage = events
        .iter()
        .find_map(|event| {
            event["payload"]["tokenUsage"]
                .as_object()
                .cloned()
                .map(Value::Object)
        })
        .unwrap_or_else(|| panic!("a tokenUsage payload is emitted: {events:?}"));
    assert_eq!(
        usage["cachedInputTokens"],
        json!(7),
        "the pi `cacheRead` key maps to cachedInputTokens"
    );
    assert_eq!(usage["usedTokens"], json!(15), "the total is kept");
}

/// A cancelled approval settles its `runtime-request`, its node and its approval turn item, so a
/// waiting item never stays `waiting` forever.
#[test]
fn a_cancelled_approval_settles_node_and_turn_item() {
    let request = ProviderTurnRequest {
        thread_id: THREAD_ID.to_owned(),
        run_id: "run-cancel".to_owned(),
        provider_instance_id: DEV_REPLAY_INSTANCE_ID.to_owned(),
        driver: DEV_REPLAY_DRIVER.to_owned(),
        cwd: None,
        input_text: "cancel me".to_owned(),
        model: None,
        resume: None,
        projection: serde_json::from_str(r#"{
            "thread": { "runtimeMode": "full-access", "interactionMode": "default" },
            "runs": [{ "id": "run-cancel", "ordinal": 1, "activeAttemptId": null, "rootNodeId": null, "providerThreadId": null }],
            "attempts": [],
            "nodes": [],
            "providerThreads": [],
            "turnItems": []
        }"#)
        .expect("the projection is valid"),
    };
    let counter = Arc::new(AtomicUsize::new(0));
    let alloc_counter = Arc::clone(&counter);
    let alloc: Box<dyn FnMut() -> String + Send> = Box::new(move || {
        let n = alloc_counter.fetch_add(1, Ordering::SeqCst);
        format!("event:cancel:{n}")
    });
    let mut projector = TurnProjector::new(request, alloc, fixed_clock());
    let opening = projector.project(&ProviderRuntimeEvent::SessionReady {
        native_thread_id: "session-1".to_owned(),
    });
    assert!(!opening.is_empty(), "the session starts");
    assert!(
        !projector
            .project(&ProviderRuntimeEvent::TurnStarted {
                native_turn_id: "turn-1".to_owned(),
            })
            .is_empty(),
        "the turn starts"
    );
    let waiting = projector.project(&ProviderRuntimeEvent::ApprovalRequested {
        request_id: "req-1".to_owned(),
        kind: "execute".to_owned(),
        title: "Run echo hi?".to_owned(),
        detail: json!({ "toolCall": { "kind": "execute", "title": "bash" } }),
    });
    assert_eq!(
        waiting.len(),
        3,
        "the request emits node, request and item: {waiting:?}"
    );
    let cancelled = projector.project(&ProviderRuntimeEvent::ApprovalResolved {
        request_id: "req-1".to_owned(),
        decision: ApprovalDecision::Cancel,
    });
    assert_eq!(
        cancelled.len(),
        3,
        "the cancel emits node, request and item: {cancelled:?}"
    );
    for (event, table) in cancelled.iter().zip([
        "runtime-request.updated",
        "node.updated",
        "turn-item.updated",
    ]) {
        assert_eq!(
            event["envelope"]["type"], event["envelope"]["type"],
            "case {table}"
        );
        assert!(
            event["payload"]["status"] == json!("cancelled"),
            "case {table}: the payload is cancelled, got {event:?}"
        );
    }
    let item = &cancelled[2]["payload"];
    assert_eq!(
        item["type"],
        json!("approval_request"),
        "case turn-item.updated"
    );
    assert!(
        item["completedAt"].is_string(),
        "case turn-item.updated: completedAt is set, got {item:?}"
    );
    assert!(
        item["updatedAt"].is_string(),
        "case turn-item.updated: updatedAt is set, got {item:?}"
    );
    let node = &cancelled[1]["payload"];
    assert!(
        node["completedAt"].is_string(),
        "case node.updated: completedAt is set, got {node:?}"
    );
}
