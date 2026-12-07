//! `thread.create` and the thread metadata commands (`Orchestrator.ts` `updatedThread`).

use serde_json::{Map, Value};

use super::{
    Envelope, OrchestratorError, Plan, ThreadState, array_field, dispatch_error, epoch_millis,
    iso_minus_millis, ordered, str_field,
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
            let queued = array_field(projection, "runs")?
                .iter()
                .any(|run| run.get("status").and_then(Value::as_str) == Some("queued"));
            if queued {
                return Err(dispatch_error(
                    command,
                    format!("Thread {thread_id} has a queued run and cannot be snoozed."),
                ));
            }
            let until = str_field(command, "snoozedUntil")?;
            epoch_millis(until)?;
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
            let completed_at = latest_run_completed_at(projection)?;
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

/// The shell's `latestRunCompletedAt`: the newest run's `completedAt`.
fn latest_run_completed_at(
    projection: &Map<String, Value>,
) -> Result<Option<String>, OrchestratorError> {
    let latest = array_field(projection, "runs")?
        .iter()
        .filter_map(Value::as_object)
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0));
    Ok(latest
        .and_then(|run| run.get("completedAt"))
        .and_then(Value::as_str)
        .map(str::to_owned))
}
