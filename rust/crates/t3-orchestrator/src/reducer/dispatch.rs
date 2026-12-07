//! `message.dispatch`, `queued-run.cancel` and `run.interrupt` before a provider turn starts.

use serde_json::{Map, Value};

use super::thread::APP_THREAD_ORDER;
use super::{
    Envelope, OrchestratorError, Plan, array_field, dispatch_error, iso_minus_millis, join_id,
    object_field, ordered, str_field,
};

/// A run in one of these states holds the thread: a new message queues behind it.
const LIVE_RUN_STATUSES: &[&str] = &["preparing", "queued", "starting", "running", "waiting"];
/// Turn items of run `n` take ordinals `n * 1_000_000 + 1 ..` (`TurnItemPositionStore`).
const RUN_ITEM_ORDINAL_STRIDE: i64 = 1_000_000;

// reason: one TS planner, building each wire record field by field in contract key order.
#[allow(clippy::too_many_lines)]
pub(crate) fn message_dispatch(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let dispatch_mode = object_field(command, "dispatchMode")?;
    let mode = str_field(dispatch_mode, "type")?;
    if !matches!(
        mode,
        "queue_after_active" | "defer_start" | "start_immediately"
    ) {
        return Err(unsupported(&format!("dispatchMode `{mode}`")));
    }
    for key in [
        "modelSelection",
        "guestMessageId",
        "notification",
        "scheduledTaskId",
        "senderThreadId",
        "linkedSender",
        "idleCompaction",
        "freshContext",
        "outputSchema",
        "context",
        "sourcePlanRef",
        "restartContinuationOfRunId",
        "usageLimitContinuationOfRunId",
        "manualContinuationOfRunId",
        "steerFollowUpOfRunId",
        "delegatedCompletion",
        "deliveryIntent",
        "explicitQueue",
    ] {
        if command.contains_key(key) {
            return Err(unsupported(&format!("`{key}`")));
        }
    }
    if !array_field(command, "attachments")?.is_empty() {
        return Err(unsupported("attachments"));
    }
    let thread_id = str_field(command, "threadId")?;
    let command_id = str_field(command, "commandId")?;
    let message_id = str_field(command, "messageId")?;
    let now = plan.now().to_owned();
    let mut thread = object_field(projection, "thread")?.clone();
    let instance_id = str_field(&thread, "providerInstanceId")?.to_owned();

    // The first fresh dispatch sets a read watermark just before it, so its completion is unread.
    if thread.get("lastVisitedAt").is_none_or(Value::is_null) {
        thread.insert("lastVisitedAt".into(), iso_minus_millis(&now, 1)?.into());
        let envelope = Envelope {
            thread_id,
            provider_instance_id: Some(&instance_id),
            ..Envelope::default()
        };
        plan.emit(
            &envelope,
            "thread.metadata-updated",
            Value::Object(ordered(thread.clone(), APP_THREAD_ORDER)),
        )?;
    }

    let runs: Vec<&Map<String, Value>> = array_field(projection, "runs")?
        .iter()
        .filter_map(Value::as_object)
        .collect();
    let ordinal = runs
        .iter()
        .filter_map(|run| run.get("ordinal").and_then(Value::as_i64))
        .max()
        .unwrap_or(0)
        + 1;
    let ordinal_text = ordinal.to_string();
    let queues = runs.iter().any(|run| {
        run.get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| LIVE_RUN_STATUSES.contains(&status))
    });
    let run_id = join_id("run", &["thread", thread_id, "ordinal", &ordinal_text]);
    let root_node_id = join_id("node", &["run", &run_id, "root"]);
    let attempt_id = join_id("run-attempt", &["run", &run_id, "attempt", "1"]);
    let scope_id = join_id("checkpoint-scope", &["thread", thread_id, "name", "root"]);
    // A deferred start has no live run: TS skips the root scope until the deferred start runs.
    let deferred = mode == "defer_start" && !queues;
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);

    // The newest run's provider thread carries the conversation; the first run opens one.
    let existing_provider_thread = runs
        .iter()
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
        .and_then(|run| run.get("providerThreadId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let provider_thread_id = if let Some(existing) = existing_provider_thread {
        existing
    } else {
        let driver = plan
            .ctx
            .provider_drivers
            .get(&instance_id)
            .cloned()
            .ok_or_else(|| {
                OrchestratorError::MissingContext(format!("the driver of instance {instance_id}"))
            })?;
        let pending = format!("pending:{run_id}");
        let provider_thread_id = join_id(
            "provider-thread",
            &["provider", &driver, "native-thread", &pending],
        );
        let mut provider_thread = Map::new();
        provider_thread.insert("id".into(), provider_thread_id.clone().into());
        provider_thread.insert("driver".into(), driver.clone().into());
        provider_thread.insert("providerInstanceId".into(), instance_id.clone().into());
        provider_thread.insert(
            "providerSessionId".into(),
            join_id(
                "provider-session",
                &["provider-instance", &instance_id, "shared"],
            )
            .into(),
        );
        provider_thread.insert("appThreadId".into(), thread_id.into());
        for key in [
            "ownerNodeId",
            "nativeThreadRef",
            "nativeConversationHeadRef",
        ] {
            provider_thread.insert(key.into(), Value::Null);
        }
        provider_thread.insert("status".into(), "not_loaded".into());
        provider_thread.insert("firstRunOrdinal".into(), ordinal.into());
        provider_thread.insert("lastRunOrdinal".into(), ordinal.into());
        provider_thread.insert("handoffIds".into(), Value::Array(Vec::new()));
        provider_thread.insert("forkedFrom".into(), Value::Null);
        provider_thread.insert("pendingBackgroundTasks".into(), Value::Array(Vec::new()));
        for key in ["contextUsage", "nativeMetadata", "goal"] {
            provider_thread.insert(key.into(), Value::Null);
        }
        provider_thread.insert("createdAt".into(), now.clone().into());
        provider_thread.insert("updatedAt".into(), now.clone().into());
        let envelope = Envelope {
            thread_id,
            driver: Some(&driver),
            provider_instance_id: Some(&instance_id),
            ..Envelope::default()
        };
        plan.emit(
            &envelope,
            "provider-thread.updated",
            Value::Object(provider_thread),
        )?;
        provider_thread_id
    };

    let queue_position = if queues {
        let tail = runs
            .iter()
            .filter(|run| run.get("status").and_then(Value::as_str) == Some("queued"))
            .filter_map(|run| run.get("queuePosition").and_then(Value::as_i64))
            .max()
            .unwrap_or(0);
        Value::from(tail + 1)
    } else {
        Value::Null
    };
    let envelope = Envelope {
        thread_id,
        run_id: Some(&run_id),
        node_id: Some(&root_node_id),
        provider_instance_id: Some(&instance_id),
        ..Envelope::default()
    };

    let mut run = Map::new();
    run.insert("id".into(), run_id.clone().into());
    run.insert("threadId".into(), thread_id.into());
    run.insert("ordinal".into(), ordinal.into());
    run.insert("providerInstanceId".into(), instance_id.clone().into());
    run.insert("modelSelection".into(), model_selection);
    run.insert("providerThreadId".into(), provider_thread_id.clone().into());
    run.insert("userMessageId".into(), message_id.into());
    run.insert("rootNodeId".into(), root_node_id.clone().into());
    run.insert("activeAttemptId".into(), attempt_id.clone().into());
    run.insert(
        "status".into(),
        (if queues {
            "queued"
        } else if mode == "defer_start" {
            "preparing"
        } else {
            "starting"
        })
        .into(),
    );
    run.insert("queuePosition".into(), queue_position);
    run.insert("requestedAt".into(), now.clone().into());
    for key in [
        "startedAt",
        "completedAt",
        "checkpointId",
        "contextHandoffId",
    ] {
        run.insert(key.into(), Value::Null);
    }
    if let Some(strategy) = dispatch_mode.get("workspaceStrategy").filter(|_| deferred) {
        run.insert("workspacePreparation".into(), strategy.clone());
    }
    plan.emit(&envelope, "run.created", Value::Object(run))?;

    let mut attempt = Map::new();
    attempt.insert("id".into(), attempt_id.into());
    attempt.insert("runId".into(), run_id.clone().into());
    attempt.insert("attemptOrdinal".into(), 1.into());
    attempt.insert("rootNodeId".into(), root_node_id.clone().into());
    attempt.insert("providerInstanceId".into(), instance_id.clone().into());
    attempt.insert("providerThreadId".into(), provider_thread_id.clone().into());
    attempt.insert("providerTurnId".into(), Value::Null);
    attempt.insert("reason".into(), "initial".into());
    attempt.insert("status".into(), "pending".into());
    attempt.insert("startedAt".into(), Value::Null);
    attempt.insert("completedAt".into(), Value::Null);
    plan.emit(&envelope, "run-attempt.created", Value::Object(attempt))?;

    let mut node = Map::new();
    node.insert("id".into(), root_node_id.clone().into());
    node.insert("threadId".into(), thread_id.into());
    node.insert("runId".into(), run_id.clone().into());
    node.insert("parentNodeId".into(), Value::Null);
    node.insert("rootNodeId".into(), root_node_id.clone().into());
    node.insert("kind".into(), "root_turn".into());
    node.insert("status".into(), "pending".into());
    node.insert("countsForRun".into(), Value::Bool(true));
    node.insert("providerThreadId".into(), provider_thread_id.clone().into());
    for key in ["providerTurnId", "nativeItemRef", "runtimeRequestId"] {
        node.insert(key.into(), Value::Null);
    }
    node.insert(
        "checkpointScopeId".into(),
        if deferred {
            Value::Null
        } else {
            scope_id.clone().into()
        },
    );
    node.insert("startedAt".into(), Value::Null);
    node.insert("completedAt".into(), Value::Null);
    plan.emit(&envelope, "node.updated", Value::Object(node))?;

    if !deferred {
        let cwd = match thread.get("worktreePath").and_then(Value::as_str) {
            Some(path) => path.to_owned(),
            None => plan
                .ctx
                .workspace_cwd
                .clone()
                .ok_or_else(|| OrchestratorError::MissingContext("the workspace cwd".into()))?,
        };
        let mut scope = Map::new();
        scope.insert("id".into(), scope_id.into());
        scope.insert("threadId".into(), thread_id.into());
        scope.insert("runId".into(), run_id.clone().into());
        scope.insert("nodeId".into(), root_node_id.clone().into());
        scope.insert("parentScopeId".into(), Value::Null);
        scope.insert("providerThreadId".into(), provider_thread_id.clone().into());
        scope.insert("kind".into(), "root_run".into());
        scope.insert("ordinalWithinParent".into(), 0.into());
        scope.insert("advancesAppRunCount".into(), Value::Bool(true));
        scope.insert("cwd".into(), cwd.into());
        scope.insert("createdAt".into(), now.clone().into());
        plan.emit(&envelope, "checkpoint-scope.created", Value::Object(scope))?;
    }

    let text = command.get("text").cloned().unwrap_or(Value::Null);
    let attachments = command.get("attachments").cloned().unwrap_or(Value::Null);
    let mut message = Map::new();
    for key in ["createdBy", "creationSource"] {
        message.insert(key.into(), command.get(key).cloned().unwrap_or(Value::Null));
    }
    // A queued message that names no model runs on the thread's pick when it starts.
    if queues {
        message.insert("followsThreadSelection".into(), Value::Bool(true));
    }
    message.insert("id".into(), message_id.into());
    message.insert("threadId".into(), thread_id.into());
    message.insert("runId".into(), run_id.clone().into());
    message.insert("nodeId".into(), root_node_id.clone().into());
    message.insert("role".into(), "user".into());
    message.insert("text".into(), text.clone());
    message.insert("attachments".into(), attachments.clone());
    message.insert("streaming".into(), Value::Bool(false));
    message.insert("createdAt".into(), now.clone().into());
    message.insert("updatedAt".into(), now.clone().into());
    plan.emit(&envelope, "message.updated", Value::Object(message))?;

    if queues {
        return Ok(());
    }
    let mut item = Map::new();
    item.insert(
        "id".into(),
        join_id("turn-item", &["message", message_id]).into(),
    );
    item.insert("threadId".into(), thread_id.into());
    item.insert("runId".into(), run_id.clone().into());
    item.insert("nodeId".into(), root_node_id.clone().into());
    item.insert("providerThreadId".into(), provider_thread_id.clone().into());
    for key in ["providerTurnId", "nativeItemRef", "parentItemId"] {
        item.insert(key.into(), Value::Null);
    }
    item.insert(
        "ordinal".into(),
        (ordinal * RUN_ITEM_ORDINAL_STRIDE + 1).into(),
    );
    item.insert("status".into(), "completed".into());
    item.insert("title".into(), Value::Null);
    for key in ["startedAt", "completedAt", "updatedAt"] {
        item.insert(key.into(), now.clone().into());
    }
    for key in ["createdBy", "creationSource"] {
        item.insert(key.into(), command.get(key).cloned().unwrap_or(Value::Null));
    }
    item.insert("type".into(), "user_message".into());
    item.insert("messageId".into(), message_id.into());
    item.insert("inputIntent".into(), "turn_start".into());
    item.insert("text".into(), text);
    item.insert("attachments".into(), attachments);
    plan.emit(&envelope, "turn-item.updated", Value::Object(item))?;

    if mode == "defer_start" {
        let driver = plan
            .ctx
            .provider_drivers
            .get(&instance_id)
            .cloned()
            .ok_or_else(|| {
                OrchestratorError::MissingContext(format!("the driver of instance {instance_id}"))
            })?;
        let mut preparation = Map::new();
        preparation.insert(
            "id".into(),
            join_id(
                "turn-item",
                &[
                    "provider",
                    &driver,
                    "native-item",
                    &format!("workspace-preparation:{run_id}"),
                ],
            )
            .into(),
        );
        preparation.insert("threadId".into(), thread_id.into());
        preparation.insert("runId".into(), run_id.clone().into());
        preparation.insert("nodeId".into(), root_node_id.clone().into());
        preparation.insert("providerThreadId".into(), provider_thread_id.clone().into());
        for key in ["providerTurnId", "nativeItemRef", "parentItemId"] {
            preparation.insert(key.into(), Value::Null);
        }
        preparation.insert(
            "ordinal".into(),
            (ordinal * RUN_ITEM_ORDINAL_STRIDE + 2).into(),
        );
        preparation.insert("status".into(), "running".into());
        preparation.insert("title".into(), "Preparing workspace".into());
        preparation.insert("startedAt".into(), now.clone().into());
        preparation.insert("completedAt".into(), Value::Null);
        preparation.insert("updatedAt".into(), now.clone().into());
        preparation.insert("type".into(), "command_execution".into());
        preparation.insert("input".into(), "Preparing workspace".into());
        plan.emit(&envelope, "turn-item.updated", Value::Object(preparation))?;
        return Ok(());
    }

    let mut start = Map::new();
    start.insert("type".into(), "provider-turn.start".into());
    start.insert("runId".into(), run_id.into());
    plan.enqueue(command_id, thread_id, start)
}

/// Plans the start of `run` after an active run settled: `startNextQueuedRun`'s write half.
///
/// Emits `run.updated` (`starting`, no queue position), the run's `user_message` turn item and the
/// `provider-turn.start` effect `command:system:start-queued:<runId>` enqueues.
pub(crate) fn start_queued_run(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    thread_id: &str,
    run: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let run_id = str_field(run, "id")?.to_owned();
    let root_node_id = str_field(run, "rootNodeId")?.to_owned();
    let instance_id = str_field(run, "providerInstanceId")?.to_owned();
    let provider_thread_id = run
        .get("providerThreadId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            OrchestratorError::InvalidInput(format!("run {run_id} has no provider thread"))
        })?;
    let message_id = str_field(run, "userMessageId")?.to_owned();
    let ordinal = run
        .get("ordinal")
        .and_then(Value::as_i64)
        .ok_or_else(|| OrchestratorError::InvalidInput(format!("run {run_id} has no ordinal")))?;
    let now = plan.now().to_owned();
    let envelope = Envelope {
        thread_id,
        run_id: Some(&run_id),
        node_id: Some(&root_node_id),
        provider_instance_id: Some(&instance_id),
        ..Envelope::default()
    };

    let mut starting = run.clone();
    starting.insert("status".into(), "starting".into());
    starting.insert("queuePosition".into(), Value::Null);
    plan.emit(&envelope, "run.updated", Value::Object(starting))?;

    let message = array_field(projection, "messages")?
        .iter()
        .filter_map(Value::as_object)
        .find(|message| message.get("id").and_then(Value::as_str) == Some(message_id.as_str()))
        .ok_or_else(|| {
            OrchestratorError::InvalidInput(format!("run {run_id} has no message {message_id}"))
        })?;
    let mut item = Map::new();
    item.insert(
        "id".into(),
        join_id("turn-item", &["message", &message_id]).into(),
    );
    item.insert("threadId".into(), thread_id.into());
    item.insert("runId".into(), run_id.clone().into());
    item.insert("nodeId".into(), root_node_id.clone().into());
    item.insert("providerThreadId".into(), provider_thread_id.into());
    for key in ["providerTurnId", "nativeItemRef", "parentItemId"] {
        item.insert(key.into(), Value::Null);
    }
    item.insert(
        "ordinal".into(),
        (ordinal * RUN_ITEM_ORDINAL_STRIDE + 1).into(),
    );
    item.insert("status".into(), "completed".into());
    item.insert("title".into(), Value::Null);
    for key in ["startedAt", "completedAt", "updatedAt"] {
        item.insert(key.into(), now.clone().into());
    }
    for key in ["createdBy", "creationSource"] {
        item.insert(key.into(), message.get(key).cloned().unwrap_or(Value::Null));
    }
    item.insert("type".into(), "user_message".into());
    item.insert("messageId".into(), message_id.clone().into());
    item.insert("inputIntent".into(), "turn_start".into());
    item.insert(
        "text".into(),
        message.get("text").cloned().unwrap_or(Value::Null),
    );
    item.insert(
        "attachments".into(),
        message.get("attachments").cloned().unwrap_or(Value::Null),
    );
    plan.emit(&envelope, "turn-item.updated", Value::Object(item))?;

    let mut start = Map::new();
    start.insert("type".into(), "provider-turn.start".into());
    start.insert("runId".into(), run_id.clone().into());
    let command_id = format!("command:system:start-queued:{run_id}");
    plan.enqueue(&command_id, thread_id, start)?;
    Ok(())
}

pub(crate) fn queued_run_cancel(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    let run = find_run(projection, command)?;
    let status = str_field(run, "status")?;
    if status != "queued" {
        return Err(dispatch_error(
            command,
            format!("Run {} is {status}, not queued.", str_field(run, "id")?),
        ));
    }
    let now = plan.now().to_owned();
    let records = RunRecords::of(projection, run)?;
    let envelope = records.envelope(thread_id);
    let mut cancelled = run.clone();
    cancelled.insert("status".into(), "cancelled".into());
    cancelled.insert("queuePosition".into(), Value::Null);
    cancelled.insert("completedAt".into(), now.clone().into());
    plan.emit(&envelope, "run.updated", Value::Object(cancelled))?;
    plan.emit(
        &envelope,
        "run-attempt.updated",
        Value::Object(finished(&records.attempt, "cancelled", &now)),
    )?;
    plan.emit(
        &envelope,
        "node.updated",
        Value::Object(finished(&records.node, "cancelled", &now)),
    )
}

// reason: one TS planner, building each wire record field by field in contract key order.
#[allow(clippy::too_many_lines)]
pub(crate) fn run_interrupt(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    if command.contains_key("holdQueue") {
        return Err(OrchestratorError::Unsupported {
            command_type: "run.interrupt".into(),
            detail: "`holdQueue`".into(),
        });
    }
    let thread_id = str_field(command, "threadId")?;
    let run = find_run(projection, command)?;
    let run_id = str_field(run, "id")?.to_owned();
    let status = str_field(run, "status")?;
    // After the provider turn starts, interrupting is the provider's job (an outbox effect).
    if let Some(provider_turn) = active_provider_turn(projection, run, status) {
        return run_interrupt_started(plan, projection, command, run, provider_turn);
    }
    // TS `dispatchRunInterrupt` takes this path for a preparing, starting or running run that
    // has no provider turn yet, whatever its `startedAt` says.
    if !matches!(status, "preparing" | "starting" | "running") {
        return Err(dispatch_error(
            command,
            format!("Run {run_id} is not interruptible."),
        ));
    }
    let now = plan.now().to_owned();
    let records = RunRecords::of(projection, run)?;
    let envelope = records.envelope(thread_id);
    let ordinal = array_field(projection, "turnItems")?
        .iter()
        .filter(|item| item.get("runId").and_then(Value::as_str) == Some(run_id.as_str()))
        .filter_map(|item| item.get("ordinal").and_then(Value::as_i64))
        .max()
        .unwrap_or(
            run.get("ordinal").and_then(Value::as_i64).unwrap_or(0) * RUN_ITEM_ORDINAL_STRIDE,
        )
        + 1;
    let request_id = join_id(
        "turn-item",
        &["run", &run_id, "signal", "interrupt-request"],
    );
    let signal = |id: String,
                  parent: Value,
                  ordinal: i64,
                  status: &str,
                  title: &str,
                  kind: &str,
                  message: Value| {
        let mut item = Map::new();
        item.insert("id".into(), id.into());
        item.insert("threadId".into(), thread_id.into());
        item.insert("runId".into(), run_id.clone().into());
        item.insert("nodeId".into(), records.node_id.clone().into());
        item.insert(
            "providerThreadId".into(),
            run.get("providerThreadId").cloned().unwrap_or(Value::Null),
        );
        item.insert("providerTurnId".into(), Value::Null);
        item.insert("nativeItemRef".into(), Value::Null);
        item.insert("parentItemId".into(), parent);
        item.insert("ordinal".into(), ordinal.into());
        item.insert("status".into(), status.into());
        item.insert("title".into(), title.into());
        for key in ["startedAt", "completedAt", "updatedAt"] {
            item.insert(key.into(), now.clone().into());
        }
        item.insert("type".into(), kind.into());
        item.insert("message".into(), message);
        Value::Object(item)
    };
    let reason = command
        .get("reason")
        .cloned()
        .unwrap_or_else(|| "Stopped by user".into());
    plan.emit(
        &envelope,
        "turn-item.updated",
        signal(
            request_id.clone(),
            Value::Null,
            ordinal,
            "completed",
            "Interrupt requested",
            "run_interrupt_request",
            reason,
        ),
    )?;
    plan.emit(
        &envelope,
        "turn-item.updated",
        signal(
            join_id("turn-item", &["run", &run_id, "signal", "interrupt-result"]),
            request_id.into(),
            ordinal + 1,
            "interrupted",
            "Interrupted",
            "run_interrupt_result",
            "Run interrupted before provider start".into(),
        ),
    )?;
    plan.emit(
        &envelope,
        "run-attempt.updated",
        Value::Object(finished(&records.attempt, "interrupted", &now)),
    )?;
    plan.emit(
        &envelope,
        "node.updated",
        Value::Object(finished(&records.node, "interrupted", &now)),
    )?;
    let mut interrupted = run.clone();
    interrupted.insert("status".into(), "interrupted".into());
    interrupted.insert("queuePosition".into(), Value::Null);
    interrupted.insert("completedAt".into(), now.into());
    plan.emit(&envelope, "run.updated", Value::Object(interrupted))
}

/// `dispatchRunInterrupt`'s provider turn: the last one of the run's active attempt, when the
/// run is running or that turn still runs.
fn active_provider_turn<'a>(
    projection: &'a Map<String, Value>,
    run: &Map<String, Value>,
    status: &str,
) -> Option<&'a Map<String, Value>> {
    let attempt_id = run.get("activeAttemptId").and_then(Value::as_str)?;
    projection
        .get("providerTurns")?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .rfind(|turn| {
            turn.get("runAttemptId").and_then(Value::as_str) == Some(attempt_id)
                && (status == "running"
                    || turn.get("status").and_then(Value::as_str) == Some("running"))
        })
}

/// `run.interrupt` once the provider turn started: the interrupt-request item, and a
/// `provider-turn.interrupt` effect the EffectWorker hands the running driver. The run settles
/// `interrupted` when the provider ends the turn.
fn run_interrupt_started(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
    run: &Map<String, Value>,
    provider_turn: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    let command_id = str_field(command, "commandId")?;
    let run_id = str_field(run, "id")?;
    let not_interruptible =
        || dispatch_error(command, format!("Run {run_id} is not interruptible."));
    let provider_thread_id = run
        .get("providerThreadId")
        .and_then(Value::as_str)
        .ok_or_else(not_interruptible)?;
    let provider_thread = array_field(projection, "providerThreads")?
        .iter()
        .filter_map(Value::as_object)
        .find(|thread| thread.get("id").and_then(Value::as_str) == Some(provider_thread_id))
        .ok_or_else(not_interruptible)?;
    let records = RunRecords::of(projection, run).map_err(|_| not_interruptible())?;
    let Some(provider_session_id) = provider_thread
        .get("providerSessionId")
        .and_then(Value::as_str)
    else {
        return Err(dispatch_error(
            command,
            format!("Provider thread {provider_thread_id} has no active provider session."),
        ));
    };
    let provider_turn_id = str_field(provider_turn, "id")?;
    let now = plan.now().to_owned();
    let ordinal = array_field(projection, "turnItems")?
        .iter()
        .filter(|item| item.get("runId").and_then(Value::as_str) == Some(run_id))
        .filter_map(|item| item.get("ordinal").and_then(Value::as_i64))
        .max()
        .unwrap_or(
            run.get("ordinal").and_then(Value::as_i64).unwrap_or(0) * RUN_ITEM_ORDINAL_STRIDE,
        )
        + 1;
    let mut item = Map::new();
    item.insert(
        "id".into(),
        join_id("turn-item", &["run", run_id, "signal", "interrupt-request"]).into(),
    );
    item.insert("threadId".into(), thread_id.into());
    item.insert("runId".into(), run_id.into());
    item.insert("nodeId".into(), records.node_id.clone().into());
    item.insert("providerThreadId".into(), provider_thread_id.into());
    item.insert("providerTurnId".into(), provider_turn_id.into());
    item.insert("nativeItemRef".into(), Value::Null);
    item.insert("parentItemId".into(), Value::Null);
    item.insert("ordinal".into(), ordinal.into());
    item.insert("status".into(), "completed".into());
    item.insert("title".into(), "Interrupt requested".into());
    for key in ["startedAt", "completedAt", "updatedAt"] {
        item.insert(key.into(), now.clone().into());
    }
    item.insert("type".into(), "run_interrupt_request".into());
    item.insert(
        "message".into(),
        command
            .get("reason")
            .cloned()
            .unwrap_or_else(|| "Stopped by user".into()),
    );
    plan.emit(
        &records.envelope(thread_id),
        "turn-item.updated",
        Value::Object(item),
    )?;
    let mut request = Map::new();
    request.insert("type".into(), "provider-turn.interrupt".into());
    request.insert("providerSessionId".into(), provider_session_id.into());
    request.insert("providerThreadId".into(), provider_thread_id.into());
    request.insert("providerTurnId".into(), provider_turn_id.into());
    plan.enqueue_with_id(
        format!("effect:{command_id}:provider-turn.interrupt:{provider_turn_id}"),
        command_id,
        thread_id,
        request,
    )
}

/// A run's active attempt and root node, as the projection holds them.
struct RunRecords {
    run_id: String,
    node_id: String,
    instance_id: String,
    attempt: Map<String, Value>,
    node: Map<String, Value>,
}

impl RunRecords {
    fn of(
        projection: &Map<String, Value>,
        run: &Map<String, Value>,
    ) -> Result<Self, OrchestratorError> {
        let attempt_id = str_field(run, "activeAttemptId")?;
        let node_id = str_field(run, "rootNodeId")?;
        let find = |field: &str, id: &str| -> Result<Map<String, Value>, OrchestratorError> {
            array_field(projection, field)?
                .iter()
                .filter_map(Value::as_object)
                .find(|record| record.get("id").and_then(Value::as_str) == Some(id))
                .cloned()
                .ok_or_else(|| OrchestratorError::InvalidInput(format!("{field} has no {id}")))
        };
        Ok(Self {
            run_id: str_field(run, "id")?.to_owned(),
            node_id: node_id.to_owned(),
            instance_id: str_field(run, "providerInstanceId")?.to_owned(),
            attempt: find("attempts", attempt_id)?,
            node: find("nodes", node_id)?,
        })
    }

    fn envelope<'a>(&'a self, thread_id: &'a str) -> Envelope<'a> {
        Envelope {
            thread_id,
            run_id: Some(&self.run_id),
            node_id: Some(&self.node_id),
            provider_instance_id: Some(&self.instance_id),
            ..Envelope::default()
        }
    }
}

fn find_run<'a>(
    projection: &'a Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<&'a Map<String, Value>, OrchestratorError> {
    let run_id = str_field(command, "runId")?;
    array_field(projection, "runs")?
        .iter()
        .filter_map(Value::as_object)
        .find(|run| run.get("id").and_then(Value::as_str) == Some(run_id))
        .ok_or_else(|| {
            dispatch_error(
                command,
                format!(
                    "Run {run_id} does not exist on thread {}.",
                    command
                        .get("threadId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                ),
            )
        })
}

fn finished(record: &Map<String, Value>, status: &str, now: &str) -> Map<String, Value> {
    let mut record = record.clone();
    record.insert("status".into(), status.into());
    record.insert("completedAt".into(), now.into());
    record
}

fn unsupported(detail: &str) -> OrchestratorError {
    OrchestratorError::Unsupported {
        command_type: "message.dispatch".into(),
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::{OrchestratorError, ReducerContext, ThreadState, decide};

    fn context() -> ReducerContext {
        ReducerContext {
            now: "2026-01-01T00:01:00.000Z".to_owned(),
            event_ids: (1..=5).map(|index| format!("event:{index}")).collect(),
            effect_ids: vec!["effect:1".to_owned()],
            provider_drivers: std::collections::BTreeMap::default(),
            workspace_cwd: Some("/workspace".to_owned()),
        }
    }

    /// A projection whose run `status` has no provider turn of its active attempt.
    fn projection(status: &str, started_at: &Value) -> Value {
        json!({
            "thread": { "id": "t1", "archivedAt": null, "deletedAt": null },
            "runs": [{
                "id": "r1",
                "threadId": "t1",
                "ordinal": 1,
                "providerInstanceId": "devReplay",
                "providerThreadId": "provider-thread:r1",
                "userMessageId": "message:r1",
                "rootNodeId": "node:run:r1:root",
                "activeAttemptId": "run-attempt:r1",
                "status": status,
                "startedAt": started_at,
            }],
            "attempts": [{ "id": "run-attempt:r1", "runId": "r1", "status": "running" }],
            "nodes": [{ "id": "node:run:r1:root", "runId": "r1", "status": "running" }],
            "providerThreads": [{
                "id": "provider-thread:r1",
                "providerSessionId": "provider-session:1"
            }],
            "providerTurns": [],
            "turnItems": [{ "id": "item-1", "runId": "r1", "ordinal": 1_000_003 }],
        })
    }

    fn interrupt(projection: &Value) -> Result<Vec<Value>, OrchestratorError> {
        decide(
            &ThreadState {
                thread: projection.as_object().cloned(),
            },
            &json!({
                "type": "run.interrupt",
                "commandId": "cmd-stop",
                "threadId": "t1",
                "runId": "r1"
            }),
            &context(),
        )
        .map(|decision| decision.events)
    }

    fn cause(error: &OrchestratorError) -> String {
        match error {
            OrchestratorError::Dispatch { cause, .. } => cause.clone(),
            other => other.receipt_error(),
        }
    }

    #[test]
    fn a_starting_run_with_started_at_interrupts_before_the_provider_turn() {
        let events = interrupt(&projection("starting", &json!("2026-01-01T00:00:30.000Z")))
            .expect("case a starting run with startedAt interrupts");
        assert_eq!(events.len(), 5, "case {events:?}");
        assert_eq!(events[0]["payload"]["type"], json!("run_interrupt_request"));
        assert_eq!(events[0]["payload"]["providerTurnId"], json!(null));
        assert_eq!(events[1]["payload"]["type"], json!("run_interrupt_result"));
        assert_eq!(
            events[1]["payload"]["message"],
            json!("Run interrupted before provider start")
        );
        assert_eq!(events[2]["payload"]["status"], json!("interrupted"));
        assert_eq!(events[3]["payload"]["status"], json!("interrupted"));
    }

    #[test]
    fn a_running_run_without_a_provider_turn_interrupts() {
        let events = interrupt(&projection("running", &json!(null)))
            .expect("case a running run without a provider turn interrupts");
        assert_eq!(events.len(), 5, "case {events:?}");
        assert_eq!(events[1]["payload"]["type"], json!("run_interrupt_result"));
    }

    #[test]
    fn a_settled_run_is_not_interruptible() {
        let error = interrupt(&projection("completed", &json!(null)))
            .expect_err("case a settled run is refused");
        assert_eq!(cause(&error), "Run r1 is not interruptible.");
    }
}
