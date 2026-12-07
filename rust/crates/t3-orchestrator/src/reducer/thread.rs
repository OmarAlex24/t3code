//! `thread.create` and the thread metadata commands (`Orchestrator.ts` `updatedThread`).

use serde_json::{Map, Value};
use t3_contracts::js::js_trim;

use super::{
    Envelope, OrchestratorError, Plan, ThreadState, dispatch_error, epoch_millis, iso_minus_millis,
    ordered, str_field,
};
use crate::reducer::object_field;

/// `OrchestrationV2AppThread` field order: the JSON codec writes a thread's keys in this order.
pub(crate) const APP_THREAD_ORDER: &[&str] = &[
    "createdBy",
    "creationSource",
    "id",
    "projectId",
    "title",
    "providerInstanceId",
    "modelSelection",
    "runtimeMode",
    "interactionMode",
    "branch",
    "worktreePath",
    "linkedPullRequest",
    "pullRequests",
    "branchPullRequest",
    "issues",
    "activeProviderThreadId",
    "historyOrigin",
    "linkOrigin",
    "delegatedFrom",
    "workflowRun",
    "handoff",
    "lineage",
    "forkedFrom",
    "createdAt",
    "updatedAt",
    "archivedAt",
    "settledOverride",
    "settledAt",
    "unsettledAt",
    "snoozedUntil",
    "snoozedAt",
    "lastSnoozeWakeAt",
    "limitRecovery",
    "guestShare",
    "pinnedAt",
    "autoSettleDisabledAt",
    "pinOrderKey",
    "activeOrderKey",
    "tags",
    "toolOverrides",
    "lastVisitedAt",
    "opens",
    "titleRegeneration",
    "lastTitleRegeneration",
    "titleRenamed",
    "rollbackRequestId",
    "rollbackFailure",
    "rollbackUnrestored",
    "deletedAt",
];

/// Optional `thread.create` fields copied onto the new thread when the command carries them.
const CREATE_PASSTHROUGH: &[&str] = &[
    "titleRenamed",
    "toolOverrides",
    "linkOrigin",
    "delegatedFrom",
    "workflowRun",
];

pub(crate) fn create(
    plan: &mut Plan<'_>,
    state: &ThreadState,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    if state.thread.is_some() {
        return Err(OrchestratorError::ThreadAlreadyExists {
            command_id: str_field(command, "commandId")?.to_owned(),
            thread_id: thread_id.to_owned(),
        });
    }
    for unsupported in ["initialMessage", "importedNativeThread"] {
        if command.contains_key(unsupported) {
            return Err(OrchestratorError::Unsupported {
                command_type: "thread.create".into(),
                detail: format!("`{unsupported}`"),
            });
        }
    }
    let model_selection = object_field(command, "modelSelection")?;
    let instance_id = str_field(model_selection, "instanceId")?;
    let now = Value::from(plan.now());
    let mut thread = Map::new();
    for key in ["createdBy", "creationSource"] {
        thread.insert(key.into(), command.get(key).cloned().unwrap_or(Value::Null));
    }
    thread.insert("id".into(), thread_id.into());
    for key in ["projectId", "title"] {
        thread.insert(key.into(), command.get(key).cloned().unwrap_or(Value::Null));
    }
    thread.insert("providerInstanceId".into(), instance_id.into());
    for key in [
        "modelSelection",
        "runtimeMode",
        "interactionMode",
        "branch",
        "worktreePath",
    ] {
        thread.insert(key.into(), command.get(key).cloned().unwrap_or(Value::Null));
    }
    thread.insert("pullRequests".into(), Value::Array(Vec::new()));
    thread.insert("activeProviderThreadId".into(), Value::Null);
    let mut lineage = Map::new();
    lineage.insert("parentThreadId".into(), Value::Null);
    lineage.insert("relationshipToParent".into(), Value::Null);
    lineage.insert("rootThreadId".into(), thread_id.into());
    thread.insert("lineage".into(), Value::Object(lineage));
    thread.insert("forkedFrom".into(), Value::Null);
    thread.insert("createdAt".into(), now.clone());
    thread.insert("updatedAt".into(), now);
    for key in [
        "archivedAt",
        "settledOverride",
        "settledAt",
        "snoozedUntil",
        "snoozedAt",
        "lastVisitedAt",
        "deletedAt",
    ] {
        thread.insert(key.into(), Value::Null);
    }
    for key in CREATE_PASSTHROUGH {
        if let Some(value) = command.get(*key) {
            thread.insert((*key).into(), value.clone());
        }
    }
    let envelope = Envelope {
        thread_id,
        provider_instance_id: Some(instance_id),
        ..Envelope::default()
    };
    plan.emit(
        &envelope,
        "thread.created",
        Value::Object(ordered(thread, APP_THREAD_ORDER)),
    )
}

/// One `thread.*` metadata command: the updated thread under its event type, plus its effects.
// reason: mirrors the TS `updatedThread` switch, one arm per metadata command.
#[allow(clippy::too_many_lines)]
pub(crate) fn metadata(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    thread: &Map<String, Value>,
    command: &Map<String, Value>,
    kind: &str,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    let command_id = str_field(command, "commandId")?;
    let provider_instance_id = str_field(thread, "providerInstanceId")?;
    let envelope = Envelope {
        thread_id,
        provider_instance_id: Some(provider_instance_id),
        ..Envelope::default()
    };
    if kind == "thread.visit" {
        return visit(plan, &envelope, thread, command);
    }
    let now = plan.now().to_owned();
    let mut next = thread.clone();
    let set = |next: &mut Map<String, Value>, key: &str, value: Value| {
        next.insert(key.to_owned(), value);
    };
    // A key TS sets to `thread.x` when `x` is absent encodes as `null`.
    let keep = |next: &mut Map<String, Value>, key: &str| {
        let value = thread.get(key).cloned().unwrap_or(Value::Null);
        next.insert(key.to_owned(), value);
    };
    let is_null = |key: &str| thread.get(key).is_none_or(Value::is_null);
    let mut effects: Vec<Map<String, Value>> = Vec::new();
    let event_type = match kind {
        "thread.archive" => {
            if !is_null("archivedAt") {
                return Err(dispatch_error(
                    command,
                    format!("Thread {thread_id} is already archived."),
                ));
            }
            set(&mut next, "archivedAt", now.clone().into());
            set(&mut next, "titleRegeneration", Value::Null);
            set(&mut next, "guestShare", Value::Null);
            set(
                &mut next,
                "pullRequests",
                pull_requests_without_watch(thread),
            );
            set(&mut next, "updatedAt", now.clone().into());
            effects.push(request("terminal.cleanup"));
            "thread.archived"
        }
        "thread.unarchive" => {
            set(&mut next, "archivedAt", Value::Null);
            set(&mut next, "updatedAt", now.clone().into());
            "thread.unarchived"
        }
        "thread.delete" => {
            set(&mut next, "deletedAt", now.clone().into());
            set(&mut next, "updatedAt", now.clone().into());
            for effect in [
                "scheduled-tasks.cleanup",
                "terminal.cleanup",
                "preview.cleanup",
                "thread-content.purge",
            ] {
                effects.push(request(effect));
            }
            "thread.deleted"
        }
        "thread.settle" => {
            let was_pinned = !is_null("pinnedAt");
            let already_settled = thread.get("settledOverride").and_then(Value::as_str)
                == Some("settled")
                && !is_null("settledAt")
                && !was_pinned;
            set(&mut next, "settledOverride", "settled".into());
            let settled_at = if already_settled {
                thread.get("settledAt").cloned().unwrap_or(Value::Null)
            } else {
                command
                    .get("settledAt")
                    .cloned()
                    .unwrap_or_else(|| now.clone().into())
            };
            set(&mut next, "settledAt", settled_at);
            set(
                &mut next,
                "limitRecovery",
                limit_recovery_with(thread, &["autoResume", "snooze"]),
            );
            set(
                &mut next,
                "pullRequests",
                pull_requests_without_watch(thread),
            );
            for key in [
                "unsettledAt",
                "pinnedAt",
                "pinOrderKey",
                "activeOrderKey",
                "snoozedUntil",
                "snoozedAt",
            ] {
                set(&mut next, key, Value::Null);
            }
            let updated_at = if already_settled && is_null("snoozedUntil") && is_null("snoozedAt") {
                thread.get("updatedAt").cloned().unwrap_or(Value::Null)
            } else {
                now.clone().into()
            };
            set(&mut next, "updatedAt", updated_at);
            "thread.settled"
        }
        "thread.unsettle" => {
            let already_active =
                thread.get("settledOverride").and_then(Value::as_str) == Some("active");
            set(&mut next, "settledOverride", "active".into());
            set(&mut next, "settledAt", Value::Null);
            if already_active {
                keep(&mut next, "unsettledAt");
            } else {
                let restored = command.get("restoreUnsettledAt").cloned();
                set(
                    &mut next,
                    "unsettledAt",
                    restored.unwrap_or_else(|| now.clone().into()),
                );
                set(&mut next, "updatedAt", now.clone().into());
            }
            "thread.unsettled"
        }
        "thread.snooze" => {
            let until = str_field(command, "snoozedUntil")?;
            let now_ms = epoch_millis(&now)?;
            let wake_in_future = epoch_millis(until).is_ok_and(|until_ms| until_ms > now_ms);
            if !wake_in_future {
                return Err(dispatch_error(
                    command,
                    format!("Thread {thread_id} snooze wake time {until} is not in the future."),
                ));
            }
            snooze_queue_is_clear(projection, command)?;
            set(&mut next, "snoozedUntil", until.into());
            let recovery = if is_null("limitRecovery") {
                Value::Null
            } else {
                limit_recovery_with(thread, &["snooze"])
            };
            set(&mut next, "limitRecovery", recovery);
            set(&mut next, "snoozedAt", now.clone().into());
            set(&mut next, "updatedAt", now.clone().into());
            "thread.snoozed"
        }
        "thread.unsnooze" => {
            let already_awake = is_null("snoozedUntil");
            set(&mut next, "snoozedUntil", Value::Null);
            set(&mut next, "snoozedAt", Value::Null);
            if already_awake {
                keep(&mut next, "lastSnoozeWakeAt");
            } else {
                set(&mut next, "lastSnoozeWakeAt", now.clone().into());
                set(&mut next, "updatedAt", now.clone().into());
            }
            "thread.unsnoozed"
        }
        "thread.auto-settle.set" => {
            let enabled = command
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    OrchestratorError::InvalidInput("`enabled` is not a boolean".into())
                })?;
            let unchanged = enabled == is_null("autoSettleDisabledAt");
            if enabled {
                set(&mut next, "autoSettleDisabledAt", Value::Null);
            } else if is_null("autoSettleDisabledAt") {
                set(&mut next, "autoSettleDisabledAt", now.clone().into());
            }
            if !unchanged {
                set(&mut next, "updatedAt", now.clone().into());
            }
            "thread.auto-settle-set"
        }
        "thread.pin" => {
            let already_pinned = !is_null("pinnedAt");
            let settled = thread.get("settledOverride").and_then(Value::as_str) == Some("settled");
            let promotes = settled || !is_null("snoozedUntil");
            if !already_pinned {
                set(&mut next, "pinnedAt", now.clone().into());
                if let Some(order_key) = command.get("orderKey") {
                    set(&mut next, "pinOrderKey", order_key.clone());
                }
            }
            if settled {
                set(&mut next, "settledOverride", "active".into());
                set(&mut next, "settledAt", Value::Null);
                set(&mut next, "unsettledAt", now.clone().into());
            }
            if is_null("snoozedUntil") {
                keep(&mut next, "lastSnoozeWakeAt");
            } else {
                set(&mut next, "lastSnoozeWakeAt", now.clone().into());
            }
            set(&mut next, "snoozedUntil", Value::Null);
            set(&mut next, "snoozedAt", Value::Null);
            if !already_pinned || promotes {
                set(&mut next, "updatedAt", now.clone().into());
            }
            "thread.pinned"
        }
        "thread.unpin" => {
            let already_unpinned = is_null("pinnedAt");
            set(&mut next, "pinnedAt", Value::Null);
            set(&mut next, "pinOrderKey", Value::Null);
            if !already_unpinned {
                set(&mut next, "updatedAt", now.clone().into());
            }
            "thread.unpinned"
        }
        "thread.tag.set" => {
            let tag = command.get("tag").cloned().unwrap_or(Value::Null);
            let tagged = command
                .get("tagged")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut tags: Vec<Value> = thread
                .get("tags")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if tagged {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            } else {
                tags.retain(|existing| *existing != tag);
            }
            set(&mut next, "tags", Value::Array(tags));
            "thread.tags-updated"
        }
        "thread.mark-unread" => {
            let completed_at = presented_run_completed_at(projection)?;
            let Some(completed_at) = completed_at else {
                return Err(dispatch_error(
                    command,
                    format!("Thread {thread_id} has no completed run to mark unread."),
                ));
            };
            set(
                &mut next,
                "lastVisitedAt",
                iso_minus_millis(&completed_at, 1)?.into(),
            );
            let snooze_expired = match thread.get("snoozedUntil").and_then(Value::as_str) {
                Some(until) => epoch_millis(until)? <= epoch_millis(&now)?,
                None => false,
            };
            if snooze_expired {
                let until = thread.get("snoozedUntil").cloned().unwrap_or(Value::Null);
                set(&mut next, "snoozedUntil", Value::Null);
                set(&mut next, "snoozedAt", Value::Null);
                set(&mut next, "lastSnoozeWakeAt", until);
            }
            "thread.marked-unread"
        }
        "thread.metadata.update" => {
            for unsupported in [
                "limitRecovery",
                "linkedPullRequest",
                "continuation",
                "regenerateTitle",
                "expectedWorktreePath",
                "expectedBranch",
                "expectedEmpty",
            ] {
                if command.contains_key(unsupported) {
                    return Err(OrchestratorError::Unsupported {
                        command_type: kind.into(),
                        detail: format!("`{unsupported}`"),
                    });
                }
            }
            if let Some(title) = command.get("title") {
                set(&mut next, "title", title.clone());
                set(&mut next, "titleRenamed", Value::Bool(true));
                set(&mut next, "titleRegeneration", Value::Null);
                let mut effect = request("provider-session.apply-thread-title");
                effect.insert("title".into(), title.clone());
                effects.push(effect);
            }
            for key in ["branch", "worktreePath"] {
                if let Some(value) = command.get(key) {
                    set(&mut next, key, value.clone());
                }
            }
            set(&mut next, "updatedAt", now.clone().into());
            "thread.metadata-updated"
        }
        "thread.runtime-mode.set" => {
            set(
                &mut next,
                "runtimeMode",
                command.get("runtimeMode").cloned().unwrap_or(Value::Null),
            );
            set(&mut next, "updatedAt", now.clone().into());
            "thread.runtime-mode-updated"
        }
        "thread.interaction-mode.set" => {
            set(
                &mut next,
                "interactionMode",
                command
                    .get("interactionMode")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            set(&mut next, "updatedAt", now.clone().into());
            "thread.interaction-mode-updated"
        }
        other => {
            return Err(OrchestratorError::Unsupported {
                command_type: other.into(),
                detail: "no planner".into(),
            });
        }
    };
    plan.emit(
        &envelope,
        event_type,
        Value::Object(ordered(next, APP_THREAD_ORDER)),
    )?;
    for effect in effects {
        plan.enqueue(command_id, thread_id, effect)?;
    }
    Ok(())
}

/// `thread.visit`: only read state moves, as a `thread.visit-recorded` of `{ lastVisitedAt, opens }`.
fn visit(
    plan: &mut Plan<'_>,
    envelope: &Envelope<'_>,
    thread: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let visited_at = str_field(command, "visitedAt")?;
    let visited_ms = epoch_millis(visited_at).map_err(|_| {
        dispatch_error(
            command,
            format!(
                "Thread {} visit time {visited_at} is not a valid timestamp.",
                envelope.thread_id
            ),
        )
    })?;
    let moves_forward = match thread.get("lastVisitedAt").and_then(Value::as_str) {
        None => true,
        Some(last) => visited_ms > epoch_millis(last)?,
    };
    let opened = command.get("opened").and_then(Value::as_bool) == Some(true);
    let opens = if opened {
        if command.contains_key("searchQuery") || !thread.get("opens").is_none_or(Value::is_null) {
            return Err(OrchestratorError::Unsupported {
                command_type: "thread.visit".into(),
                detail: "recordThreadOpen decay over earlier opens or a search pick".into(),
            });
        }
        let mut opens = Map::new();
        opens.insert("openedAt".into(), epoch_millis(plan.now())?.into());
        opens.insert("score".into(), 1.into());
        opens.insert("picks".into(), Value::Array(Vec::new()));
        Some(Value::Object(opens))
    } else {
        None
    };
    if !moves_forward && opens.is_none() {
        return Ok(());
    }
    let mut payload = Map::new();
    let last_visited = if moves_forward {
        Value::from(visited_at)
    } else {
        thread.get("lastVisitedAt").cloned().unwrap_or(Value::Null)
    };
    payload.insert("lastVisitedAt".into(), last_visited);
    if let Some(opens) = opens {
        payload.insert("opens".into(), opens);
    }
    plan.emit(envelope, "thread.visit-recorded", Value::Object(payload))
}

fn request(kind: &str) -> Map<String, Value> {
    let mut request = Map::new();
    request.insert("type".into(), kind.into());
    request
}

/// `limitRecovery` with the given flags cleared, or the (null-encoded) absent value.
fn limit_recovery_with(thread: &Map<String, Value>, cleared: &[&str]) -> Value {
    match thread.get("limitRecovery") {
        Some(Value::Object(recovery)) => {
            let mut recovery = recovery.clone();
            for flag in cleared {
                recovery.insert((*flag).into(), Value::Bool(false));
            }
            Value::Object(recovery)
        }
        _ => Value::Null,
    }
}

/// `pullRequests?.map((link) => withPullRequestWatch(link, undefined))`: a live watch ends.
fn pull_requests_without_watch(thread: &Map<String, Value>) -> Value {
    let Some(links) = thread.get("pullRequests").and_then(Value::as_array) else {
        return Value::Null;
    };
    Value::Array(
        links
            .iter()
            .map(|link| {
                let Some(link) = link.as_object() else {
                    return link.clone();
                };
                let mut rest = link.clone();
                let previous = rest.shift_remove("watch");
                let ended = rest.shift_remove("endedWatch");
                if let Some(ended) = previous.or(ended) {
                    rest.insert("endedWatch".into(), ended);
                }
                Value::Object(rest)
            })
            .collect(),
    )
}

/// The shell's `latestRunCompletedAt`: the presented run's `completedAt`.
fn presented_run_completed_at(
    projection: &Map<String, Value>,
) -> Result<Option<String>, OrchestratorError> {
    let runs: Vec<&Map<String, Value>> = records(projection, "runs");
    let messages = records(projection, "messages");
    let turn_items = records(projection, "turnItems");
    let ordinal_of = |run: &&Map<String, Value>| run.get("ordinal").and_then(Value::as_i64);
    let id_of = |run: &&Map<String, Value>| {
        run.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mut candidates: Vec<&&Map<String, Value>> = runs
        .iter()
        .filter(|run| {
            !(run.get("status").and_then(Value::as_str) == Some("queued")
                && run.get("queueHeld").and_then(Value::as_bool) == Some(true))
        })
        .collect();
    // `ORDER BY ordinal DESC, run_id DESC`.
    candidates.sort_by(|a, b| {
        ordinal_of(b)
            .cmp(&ordinal_of(a))
            .then_with(|| id_of(b).cmp(&id_of(a)))
    });
    for candidate in candidates {
        if is_silent_run(candidate, &messages, &turn_items) {
            continue;
        }
        let completed_at = candidate.get("completedAt").and_then(Value::as_str);
        let cancelled_never_started = candidate.get("status").and_then(Value::as_str)
            == Some("cancelled")
            && candidate.get("startedAt").is_none_or(Value::is_null);
        if cancelled_never_started && let Some(completed_str) = completed_at {
            let completed_ms = epoch_millis(completed_str)?;
            let replaced = runs.iter().any(|earlier| {
                ordinal_of(earlier)
                    .is_some_and(|ordinal| ordinal < ordinal_of(candidate).unwrap_or(i64::MIN))
                    && earlier.get("status").and_then(Value::as_str) != Some("queued")
                    && is_silent_run(earlier, &messages, &turn_items)
                    && earlier
                        .get("completedAt")
                        .and_then(Value::as_str)
                        .is_none_or(|at| epoch_millis(at).is_ok_and(|at| at >= completed_ms))
            });
            if replaced {
                continue;
            }
        }
        return Ok(completed_at.map(str::to_owned));
    }
    Ok(None)
}

/// `is_silent_shell_run`: a non-failed run whose user message is an idle `/compact` prompt and
/// that has no failed compaction turn item.
fn is_silent_run(
    run: &Map<String, Value>,
    messages: &[&Map<String, Value>],
    turn_items: &[&Map<String, Value>],
) -> bool {
    if run.get("status").and_then(Value::as_str) == Some("failed") {
        return false;
    }
    let user_message_id = run.get("userMessageId").and_then(Value::as_str);
    let idle_prompt = messages.iter().any(|message| {
        user_message_id.is_some_and(|id| message.get("id").and_then(Value::as_str) == Some(id))
            && is_idle_compaction_message(message)
    });
    let failed_compaction = turn_items.iter().any(|item| {
        run.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| item.get("runId").and_then(Value::as_str) == Some(id))
            && item.get("type").and_then(Value::as_str) == Some("compaction")
            && item.get("status").and_then(Value::as_str) == Some("failed")
    });
    idle_prompt && !failed_compaction
}

/// The SQL's `is_idle_compaction_message` predicate over one message record.
fn is_idle_compaction_message(message: &Map<String, Value>) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let idle_prompt = matches!(
        message.get("text").and_then(Value::as_str),
        Some(text) if js_trim(text).to_lowercase() == "/compact"
    );
    if !idle_prompt {
        return false;
    }
    let attachments = message
        .get("attachments")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if attachments != 0 {
        return false;
    }
    let idle_compaction = message
        .get("idleCompaction")
        .is_some_and(|value| !value.is_null());
    let agent_server = message.get("createdBy").and_then(Value::as_str) == Some("agent")
        && message.get("creationSource").and_then(Value::as_str) == Some("server");
    idle_compaction || agent_server
}

/// The snooze guards: a future wake, no pending approval, and no user run waiting in the queue.
fn snooze_queue_is_clear(
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    let pending_approval = records(projection, "runtimeRequests")
        .iter()
        .any(|request| {
            request.get("status").and_then(Value::as_str) == Some("pending")
                && request.get("kind").and_then(Value::as_str) != Some("user_input")
        });
    if pending_approval {
        return Err(dispatch_error(
            command,
            format!("Thread {thread_id} has a pending approval and cannot be snoozed."),
        ));
    }
    let runs = records(projection, "runs");
    let queued: Vec<&&Map<String, Value>> = runs
        .iter()
        .filter(|run| run.get("status").and_then(Value::as_str) == Some("queued"))
        .collect();
    let messages = records(projection, "messages");
    let automatic = |run: &&Map<String, Value>| {
        let message_id = run.get("userMessageId").and_then(Value::as_str);
        messages.iter().any(|message| {
            message_id.is_some_and(|id| message.get("id").and_then(Value::as_str) == Some(id))
                && ["notification", "delegatedCompletion", "scheduledTaskId"]
                    .iter()
                    .any(|key| message.contains_key(*key))
        })
    };
    let user_runs: Vec<&&Map<String, Value>> = queued
        .iter()
        .copied()
        .filter(|run| !automatic(run))
        .collect();
    if user_runs.is_empty() {
        return Ok(());
    }
    // User work waiting behind a usage limit cannot start until the reset or the user acts.
    let latest = latest_executed_run(&runs)?;
    let mut held_behind_limit =
        latest.is_some_and(|run| run.get("status").and_then(Value::as_str) == Some("failed"));
    for run in &user_runs {
        if !held_behind_limit {
            break;
        }
        held_behind_limit = match run.get("providerInstanceId").and_then(Value::as_str) {
            Some(instance) => usage_limit_holds_queue(projection, instance)?,
            None => false,
        };
    }
    if !held_behind_limit {
        return Err(dispatch_error(
            command,
            format!("Thread {thread_id} has a queued run and cannot be snoozed."),
        ));
    }
    Ok(())
}

/// The projection array as records; a missing array reads as empty.
fn records<'a>(projection: &'a Map<String, Value>, key: &str) -> Vec<&'a Map<String, Value>> {
    projection
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// `latestExecutedRun`: the newest run that ran (queued and never-started cancels do not count).
fn latest_executed_run<'a>(
    runs: &'a [&'a Map<String, Value>],
) -> Result<Option<&'a &'a Map<String, Value>>, OrchestratorError> {
    let mut latest: Option<&'a &'a Map<String, Value>> = None;
    for run in runs {
        match run.get("status").and_then(Value::as_str) {
            Some("queued") => continue,
            Some("cancelled") if run.get("startedAt").is_none_or(Value::is_null) => continue,
            _ => {}
        }
        let replaces = match latest {
            Some(current) => run_ran_after(run, current)?,
            None => true,
        };
        if replaces {
            latest = Some(run);
        }
    }
    Ok(latest)
}

/// `runRanAfter`: later completion wins; a tie breaks on the larger ordinal.
fn run_ran_after(
    run: &Map<String, Value>,
    other: &Map<String, Value>,
) -> Result<bool, OrchestratorError> {
    let end = |candidate: &Map<String, Value>| -> Result<i64, OrchestratorError> {
        match candidate.get("completedAt").and_then(Value::as_str) {
            Some(at) => epoch_millis(at),
            None => Ok(i64::MAX),
        }
    };
    let ordinal = |candidate: &Map<String, Value>| {
        candidate
            .get("ordinal")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let (run_end, other_end) = (end(run)?, end(other)?);
    if run_end == other_end {
        return Ok(ordinal(run) > ordinal(other));
    }
    Ok(run_end > other_end)
}

/// `usageLimitHoldsQueue` without `now`: the instance's latest run is usage-limit blocked.
fn usage_limit_holds_queue(
    projection: &Map<String, Value>,
    instance_id: &str,
) -> Result<bool, OrchestratorError> {
    let runs = records(projection, "runs");
    let latest_session = records(projection, "providerSessions")
        .into_iter()
        .filter(|session| {
            session.get("providerInstanceId").and_then(Value::as_str) == Some(instance_id)
        })
        .reduce(|latest, candidate| {
            let newer = match (
                candidate.get("updatedAt").and_then(Value::as_str),
                latest.get("updatedAt").and_then(Value::as_str),
            ) {
                (Some(candidate_at), Some(latest_at)) => matches!(
                    (epoch_millis(candidate_at).ok(), epoch_millis(latest_at).ok()),
                    (Some(candidate_ms), Some(latest_ms)) if candidate_ms > latest_ms
                ),
                _ => false,
            };
            if newer { candidate } else { latest }
        });
    let session_error = latest_session
        .and_then(|session| session.get("lastError"))
        .and_then(Value::as_str);
    let instance_runs: Vec<&Map<String, Value>> = runs
        .iter()
        .copied()
        .filter(|run| run.get("providerInstanceId").and_then(Value::as_str) == Some(instance_id))
        .collect();
    let limited = usage_limit_blocked_run(
        &instance_runs,
        &records(projection, "turnItems"),
        session_error,
    )?;
    let Some(limited) = limited else {
        return Ok(false);
    };
    let latest = latest_executed_run(&runs)?;
    Ok(latest.is_some_and(|run| {
        run.get("id").and_then(Value::as_str) == limited.get("id").and_then(Value::as_str)
    }))
}

/// `usageLimitBlockedRun`: the instance's latest executed run failed on its usage limit.
fn usage_limit_blocked_run<'a>(
    runs: &'a [&'a Map<String, Value>],
    turn_items: &[&Map<String, Value>],
    session_error: Option<&str>,
) -> Result<Option<&'a &'a Map<String, Value>>, OrchestratorError> {
    let Some(executed) = latest_executed_run(runs)? else {
        return Ok(None);
    };
    if executed.get("status").and_then(Value::as_str) != Some("failed") {
        return Ok(None);
    }
    let failure = latest_root_provider_failure(executed, turn_items);
    let summary = thread_error_summary(failure.as_ref(), session_error);
    Ok((summary.last_error_class.as_deref() == Some("usage_limit")).then_some(executed))
}

/// `latestRootProviderFailure`: the newest failed error item on the run's root node.
fn latest_root_provider_failure(
    run: &Map<String, Value>,
    turn_items: &[&Map<String, Value>],
) -> Option<Value> {
    if run.get("status").and_then(Value::as_str) != Some("failed") {
        return None;
    }
    let run_id = run.get("id").and_then(Value::as_str).unwrap_or("");
    let root_node_id = run.get("rootNodeId").and_then(Value::as_str).unwrap_or("");
    let mut latest: Option<&&Map<String, Value>> = None;
    for item in turn_items {
        if item.get("type").and_then(Value::as_str) != Some("error")
            || item.get("status").and_then(Value::as_str) != Some("failed")
            || item.get("runId").and_then(Value::as_str) != Some(run_id)
            || item.get("nodeId").and_then(Value::as_str) != Some(root_node_id)
        {
            continue;
        }
        let newer = |candidate: &Map<String, Value>, current: &Map<String, Value>| {
            let key = |item: &Map<String, Value>| {
                (
                    epoch_millis(item.get("updatedAt").and_then(Value::as_str).unwrap_or(""))
                        .unwrap_or(0),
                    item.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
                    item.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                )
            };
            key(candidate) > key(current)
        };
        if latest.is_none_or(|current| newer(item, current)) {
            latest = Some(item);
        }
    }
    latest.and_then(|item| item.get("failure").cloned())
}

/// `threadErrorSummary` over a root failure and the session's error text.
fn thread_error_summary(
    failure: Option<&Value>,
    session_error: Option<&str>,
) -> ThreadErrorSummary {
    let current = match session_error {
        Some(error)
            if Some(error)
                != failure
                    .and_then(|failure| failure.get("message"))
                    .and_then(Value::as_str) =>
        {
            None
        }
        _ => failure,
    };
    ThreadErrorSummary {
        usage_limit_reset_at: (current
            .and_then(|failure| failure.get("class"))
            .and_then(Value::as_str)
            == Some("usage_limit"))
        .then(|| {
            current
                .and_then(|failure| failure.get("resetAt"))
                .cloned()
                .unwrap_or(Value::Null)
        }),
        last_error: session_error.map(str::to_owned).or_else(|| {
            current
                .and_then(|failure| failure.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        }),
        last_error_class: current
            .and_then(|failure| failure.get("class"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        last_error_code: current
            .and_then(|failure| failure.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

/// The `threadErrorSummary` result.
// reason: `threadErrorSummary` ports whole; only `last_error_class` feeds the snooze guard.
#[allow(dead_code)]
struct ThreadErrorSummary {
    usage_limit_reset_at: Option<Value>,
    last_error: Option<String>,
    last_error_class: Option<String>,
    last_error_code: Option<String>,
}

#[cfg(test)]
mod tests {
    // reason: tests may panic on unexpected shapes.
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::super::{OrchestratorError, ReducerContext, ThreadState, decide};

    const NOW: &str = "2026-01-01T00:01:00.000Z";
    const FUTURE: &str = "2026-01-02T00:00:00.000Z";

    fn context() -> ReducerContext {
        ReducerContext {
            now: NOW.to_owned(),
            event_ids: vec!["event:1".to_owned()],
            effect_ids: Vec::new(),
            provider_drivers: BTreeMap::new(),
            workspace_cwd: None,
        }
    }

    fn state(
        runs: &Value,
        messages: &Value,
        runtime_requests: &Value,
        turn_items: &Value,
    ) -> ThreadState {
        let projection = json!({
            "thread": {
                "id": "t1",
                "providerInstanceId": "codex",
                "deletedAt": null,
            },
            "runs": runs,
            "messages": messages,
            "runtimeRequests": runtime_requests,
            "turnItems": turn_items,
            "providerSessions": [],
        });
        ThreadState {
            thread: projection.as_object().cloned(),
        }
    }

    fn empty_state() -> ThreadState {
        state(&json!([]), &json!([]), &json!([]), &json!([]))
    }

    fn snooze_command(until: &str) -> Value {
        json!({"type": "thread.snooze", "commandId": "cmd:snooze", "threadId": "t1", "snoozedUntil": until})
    }

    fn mark_unread_command() -> Value {
        json!({"type": "thread.mark-unread", "commandId": "cmd:unread", "threadId": "t1"})
    }

    fn rejected(error: OrchestratorError, expected: &str) {
        match error {
            OrchestratorError::Dispatch { cause, .. } => assert_eq!(cause, expected),
            other => panic!("expected a dispatch rejection, got {other:?}"),
        }
    }

    fn snoozed_until(decision_events: &[Value]) -> &Value {
        &decision_events[0]["payload"]["snoozedUntil"]
    }

    #[test]
    fn a_snooze_wake_time_in_the_past_is_rejected() {
        let error = decide(
            &empty_state(),
            &snooze_command("2025-01-01T00:00:00.000Z"),
            &context(),
        )
        .expect_err("a past wake time is rejected");
        rejected(
            error,
            "Thread t1 snooze wake time 2025-01-01T00:00:00.000Z is not in the future.",
        );
    }

    #[test]
    fn a_pending_approval_blocks_the_snooze_but_user_input_does_not() {
        let approval = json!([{"status": "pending", "kind": "command_approval"}]);
        let error = decide(
            &state(&json!([]), &json!([]), &approval, &json!([])),
            &snooze_command(FUTURE),
            &context(),
        )
        .expect_err("a pending approval is rejected");
        rejected(
            error,
            "Thread t1 has a pending approval and cannot be snoozed.",
        );
        let user_input = json!([{"status": "pending", "kind": "user_input"}]);
        let decision = decide(
            &state(&json!([]), &json!([]), &user_input, &json!([])),
            &snooze_command(FUTURE),
            &context(),
        )
        .expect("a pending user input does not block the snooze");
        assert_eq!(snoozed_until(&decision.events), &Value::from(FUTURE));
    }

    #[test]
    fn an_automatic_queued_run_does_not_block_the_snooze() {
        let runs = json!([{"id": "r1", "ordinal": 1, "status": "queued", "userMessageId": "m1", "providerInstanceId": "codex", "startedAt": null, "completedAt": null}]);
        for marker in [
            json!({"notification": {"source": {"kind": "command"}}}),
            json!({"scheduledTaskId": "task:1"}),
        ] {
            let mut message = json!({"id": "m1", "role": "user", "text": "wake"})
                .as_object()
                .cloned()
                .expect("an object");
            message.extend(marker.as_object().cloned().expect("an object"));
            let messages = json!([Value::Object(message)]);
            let decision = decide(
                &state(&runs, &messages, &json!([]), &json!([])),
                &snooze_command(FUTURE),
                &context(),
            )
            .expect("an automatic queued run does not block the snooze");
            assert_eq!(snoozed_until(&decision.events), &Value::from(FUTURE));
        }
    }

    #[test]
    fn a_plain_queued_run_blocks_the_snooze() {
        let runs = json!([{"id": "r1", "ordinal": 1, "status": "queued", "userMessageId": "m1", "providerInstanceId": "codex", "startedAt": null, "completedAt": null}]);
        let messages = json!([{"id": "m1", "role": "user", "text": "hello"}]);
        let error = decide(
            &state(&runs, &messages, &json!([]), &json!([])),
            &snooze_command(FUTURE),
            &context(),
        )
        .expect_err("a queued user run is rejected");
        rejected(error, "Thread t1 has a queued run and cannot be snoozed.");
    }

    #[test]
    fn a_user_run_behind_a_usage_limit_is_allowed() {
        let runs = json!([
            {"id": "r1", "ordinal": 1, "status": "failed", "userMessageId": "m1", "providerInstanceId": "codex", "rootNodeId": "n1", "startedAt": "2026-01-01T00:00:00.000Z", "completedAt": "2026-01-01T00:00:30.000Z"},
            {"id": "r2", "ordinal": 2, "status": "queued", "userMessageId": "m2", "providerInstanceId": "codex", "startedAt": null, "completedAt": null}
        ]);
        let messages = json!([{"id": "m2", "role": "user", "text": "hello"}]);
        let turn_items = json!([{
            "id": "i1", "runId": "r1", "nodeId": "n1", "ordinal": 1, "status": "failed",
            "updatedAt": "2026-01-01T00:00:30.000Z", "type": "error",
            "failure": {"class": "usage_limit", "message": "limited", "code": null, "retryable": null}
        }]);
        let decision = decide(
            &state(&runs, &messages, &json!([]), &turn_items),
            &snooze_command(FUTURE),
            &context(),
        )
        .expect("a usage-limited queue does not block the snooze");
        assert_eq!(snoozed_until(&decision.events), &Value::from(FUTURE));
    }

    #[test]
    fn mark_unread_uses_the_presented_run_not_the_highest_ordinal() {
        let runs = json!([
            {"id": "r1", "ordinal": 1, "status": "completed", "userMessageId": "m1", "completedAt": "2026-01-01T00:00:10.000Z"},
            {"id": "r2", "ordinal": 2, "status": "queued", "queueHeld": true, "userMessageId": "m2", "completedAt": null}
        ]);
        let decision = decide(
            &state(&runs, &json!([]), &json!([]), &json!([])),
            &mark_unread_command(),
            &context(),
        )
        .expect("a held queued run is not presented");
        assert_eq!(decision.events[0]["type"], "thread.marked-unread");
        assert_eq!(
            decision.events[0]["payload"]["lastVisitedAt"],
            "2026-01-01T00:00:09.999Z"
        );
    }

    #[test]
    fn mark_unread_skips_a_silent_compact_run() {
        let runs = json!([
            {"id": "r1", "ordinal": 1, "status": "completed", "userMessageId": "m1", "completedAt": "2026-01-01T00:00:10.000Z"},
            {"id": "r2", "ordinal": 2, "status": "completed", "userMessageId": "m2", "completedAt": "2026-01-01T00:00:20.000Z"}
        ]);
        let messages = json!([
            {"id": "m1", "role": "user", "text": "hello"},
            {"id": "m2", "role": "user", "text": " /compact ", "attachments": [], "idleCompaction": {"kind": "idle"}}
        ]);
        let decision = decide(
            &state(&runs, &messages, &json!([]), &json!([])),
            &mark_unread_command(),
            &context(),
        )
        .expect("the silent run is skipped");
        assert_eq!(
            decision.events[0]["payload"]["lastVisitedAt"],
            "2026-01-01T00:00:09.999Z"
        );
    }

    #[test]
    fn mark_unread_without_a_presented_run_is_rejected() {
        let error = decide(&empty_state(), &mark_unread_command(), &context())
            .expect_err("no runs means no completed run");
        rejected(error, "Thread t1 has no completed run to mark unread.");
    }
}
