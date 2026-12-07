//! Projection writers the event sink applies inside its write transaction (lane F2-04).

use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

use crate::event_sink::DomainEvent;

/// Schema version the sink records in `orchestration_v2_projection_metadata`.
pub const PROJECTION_SCHEMA_VERSION: i64 = 2;

/// Thread payload events that rewrite the thread row from their own payload.
const THREAD_PAYLOAD_EVENTS: [&str; 25] = [
    "thread.created",
    "thread.archived",
    "thread.unarchived",
    "thread.deleted",
    "thread.settled",
    "thread.unsettled",
    "thread.snoozed",
    "thread.unsnoozed",
    "thread.auto-settle-set",
    "thread.pinned",
    "thread.unpinned",
    "thread.pin-reordered",
    "thread.active-reordered",
    "thread.tags-updated",
    "thread.tool-overrides-updated",
    "thread.visited",
    "thread.marked-unread",
    "thread.metadata-updated",
    "thread.pull-request-synced",
    "thread.issue-synced",
    "thread.runtime-mode-updated",
    "thread.interaction-mode-updated",
    "thread.model-selection-updated",
    "thread.provider-switched",
    "thread.guest-share-updated",
];

/// Thread events that read the thread row and then bump nothing afterwards.
const THREAD_NO_TOUCH_EVENTS: [&str; 1] = ["thread.visit-recorded"];

/// Whether `kind` rewrites the thread row from its payload instead of only touching `updated_at`.
#[must_use]
pub fn rewrites_thread_row(kind: &str) -> bool {
    THREAD_PAYLOAD_EVENTS.contains(&kind)
}

/// A projection write failed, or the event type is not one this port applies.
#[derive(Debug, Error)]
pub enum ProjectionError {
    #[error("Unsupported orchestration V2 event type {event_type}.")]
    UnsupportedEvent { event_type: String },
    #[error("Missing {field} in the {event_type} payload.")]
    MissingField { event_type: String, field: String },
    #[error("Position allocation returned no row for {turn_item_id}.")]
    PositionMissing { turn_item_id: String },
    #[error("Failed to decode a projection payload: {0}")]
    Payload(#[from] serde_json::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

impl ProjectionError {
    /// The TypeScript error tag this variant corresponds to.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::UnsupportedEvent { .. } | Self::MissingField { .. } | Self::Payload(_) => {
                "ProjectionStoreApplyEventError"
            }
            Self::PositionMissing { .. } => "TurnItemPositionStoreError",
            Self::Sqlite(_) => "SqlError",
        }
    }
}

fn missing(event: &DomainEvent, name: &str) -> ProjectionError {
    ProjectionError::MissingField {
        event_type: event.kind.clone(),
        field: name.to_owned(),
    }
}

fn field<'a>(
    payload: &'a Value,
    event: &DomainEvent,
    name: &str,
) -> Result<&'a Value, ProjectionError> {
    payload.get(name).ok_or_else(|| missing(event, name))
}

fn string_field(
    payload: &Value,
    event: &DomainEvent,
    name: &str,
) -> Result<String, ProjectionError> {
    field(payload, event, name)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| missing(event, name))
}

fn optional_string(
    payload: &Value,
    event: &DomainEvent,
    name: &str,
) -> Result<Option<String>, ProjectionError> {
    match field(payload, event, name)? {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.clone())),
        _ => Err(missing(event, name)),
    }
}

fn bool_int(value: &Value) -> i64 {
    i64::from(value.as_bool().unwrap_or(false))
}

fn int_field(payload: &Value, event: &DomainEvent, name: &str) -> Result<i64, ProjectionError> {
    field(payload, event, name)?
        .as_i64()
        .ok_or_else(|| missing(event, name))
}

fn nullable_i64(
    payload: &Value,
    event: &DomainEvent,
    name: &str,
) -> Result<Option<i64>, ProjectionError> {
    match field(payload, event, name)? {
        Value::Null => Ok(None),
        Value::Number(value) => value.as_i64().ok_or_else(|| missing(event, name)).map(Some),
        _ => Err(missing(event, name)),
    }
}

fn ordinal_field(payload: &Value, event: &DomainEvent) -> Result<i64, ProjectionError> {
    let value = field(payload, event, "ordinal")?;
    value.as_i64().ok_or_else(|| missing(event, "ordinal"))
}

/// Applies one stored event to the projection tables; the caller's transaction commits.
///
/// FTS and item-count tables are maintained by SQL triggers, so this writes only the projection
/// rows the TypeScript `ProjectionStore.apply` writes.
pub fn apply(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    match event.kind.as_str() {
        _ if rewrites_thread_row(&event.kind) => apply_thread(tx, event)?,
        "run.created" | "run.updated" => apply_run(tx, event)?,
        "run-attempt.created" | "run-attempt.updated" => apply_run_attempt(tx, event)?,
        "node.updated" => apply_node(tx, event)?,
        "checkpoint-scope.created" => apply_checkpoint_scope(tx, event)?,
        "provider-thread.updated" => apply_provider_thread(tx, event)?,
        "thread.visit-recorded" => apply_thread_visit_recorded(tx, event)?,
        "message.updated" => apply_message(tx, event)?,
        "turn-item.updated" => apply_turn_item(tx, event)?,
        "subagent.updated" => apply_subagent(tx, event)?,
        "provider-session.attached" | "provider-session.updated" => {
            apply_provider_session(tx, event)?;
        }
        "provider-session.detached" => apply_provider_session_detached(tx, event)?,
        "provider-turn.updated" => apply_provider_turn(tx, event)?,
        "runtime-request.updated" => apply_runtime_request(tx, event)?,
        "plan.updated" => apply_plan(tx, event)?,
        "checkpoint.captured" => apply_checkpoint(tx, event)?,
        // TS applies `checkpoint.rollback-requested` as a no-op.
        "checkpoint.rollback-requested" => {}
        "context-handoff.updated" => apply_context_handoff(tx, event)?,
        "context-transfer.created" | "context-transfer.updated" => {
            apply_context_transfer(tx, event)?;
        }
        "run.background-work-cancelled" => {
            apply_run_payload_patch(tx, event, "restartCancelledBackgroundWork")?;
        }
        "run.output-submitted" => apply_run_payload_patch(tx, event, "output")?,
        other => {
            return Err(ProjectionError::UnsupportedEvent {
                event_type: other.to_owned(),
            });
        }
    }
    // Any other event still bumps its thread's `updated_at` to the event's instant.
    if !rewrites_thread_row(&event.kind) && !THREAD_NO_TOUCH_EVENTS.contains(&event.kind.as_str()) {
        touch_thread(tx, &event.thread_id, &event.occurred_at)?;
    }
    Ok(())
}

/// Thread payload keys the schema declares optional but never nullable; a `null` value for one
/// of them reads as absent, and the TypeScript codec stores no key at all.
const THREAD_NULLABLE_EXEMPT_KEYS: [&str; 12] = [
    "historyOrigin",
    "linkOrigin",
    "delegatedFrom",
    "workflowRun",
    "handoff",
    "issues",
    "tags",
    "toolOverrides",
    "titleRenamed",
    "rollbackRequestId",
    "pullRequests",
    "opens",
];

/// Strips `null` values from schema-optional, non-nullable thread keys so the stored payload
/// matches what the TypeScript encoder writes (an optional field the codec cannot represent is
/// omitted entirely).
fn thread_payload_for_storage(payload: &Value) -> Value {
    let Some(object) = payload.as_object() else {
        return payload.clone();
    };
    let mut stored = Map::with_capacity(object.len());
    for (key, value) in object {
        if value.is_null() && THREAD_NULLABLE_EXEMPT_KEYS.contains(&key.as_str()) {
            continue;
        }
        stored.insert(key.clone(), value.clone());
    }
    Value::Object(stored)
}

fn apply_thread(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = thread_payload_for_storage(payload).to_string();
    // `ProjectionStore.ts` queues the settle script before the thread upsert; a re-emitted
    // settlement keeps its `settledAt` and is skipped by the `NOT EXISTS` guard.
    if event.kind == "thread.settled"
        && payload.get("settledOverride").and_then(Value::as_str) == Some("settled")
        && payload
            .get("worktreePath")
            .is_some_and(|value| !value.is_null())
    {
        // TS reads `settledAt` from the encoded payload as a nullable string; anything not a
        // string reads as absent and queues no script.
        if let Some(settled_at) = payload.get("settledAt").and_then(Value::as_str) {
            tx.execute(
                "INSERT INTO pending_settle_scripts (thread_id, settled_at)
                 SELECT ?1, ?2
                 WHERE NOT EXISTS (
                   SELECT 1 FROM orchestration_v2_projection_threads
                   WHERE thread_id = ?1
                     AND json_extract(payload_json, '$.settledAt') = ?2
                 )
                 ON CONFLICT (thread_id) DO UPDATE SET settled_at = excluded.settled_at",
                rusqlite::params![event.thread_id, settled_at],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO orchestration_v2_projection_threads (
           thread_id, project_id, title, default_provider, provider_instance_id, runtime_mode,
           interaction_mode, active_provider_thread_id, created_at, updated_at, archived_at,
           deleted_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(thread_id)
         DO UPDATE SET
           project_id = excluded.project_id,
           title = excluded.title,
           default_provider = excluded.default_provider,
           provider_instance_id = excluded.provider_instance_id,
           runtime_mode = excluded.runtime_mode,
           interaction_mode = excluded.interaction_mode,
           active_provider_thread_id = excluded.active_provider_thread_id,
           created_at = excluded.created_at,
           updated_at = excluded.updated_at,
           archived_at = excluded.archived_at,
           deleted_at = excluded.deleted_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "projectId")?,
            string_field(payload, event, "title")?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "runtimeMode")?,
            string_field(payload, event, "interactionMode")?,
            optional_string(payload, event, "activeProviderThreadId")?,
            string_field(payload, event, "createdAt")?,
            string_field(payload, event, "updatedAt")?,
            optional_string(payload, event, "archivedAt")?,
            optional_string(payload, event, "deletedAt")?,
            payload_json,
        ],
    )?;
    if event.kind == "thread.created" {
        apply_fork_runs(tx, payload, event)?;
    }
    Ok(())
}

fn apply_fork_runs(
    tx: &Transaction<'_>,
    payload: &Value,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    let Some(fork) = payload.get("forkedFrom").filter(|fork| fork.is_object()) else {
        return Ok(());
    };
    if fork.get("type").and_then(Value::as_str) != Some("run") {
        return Ok(());
    }
    let Some(source_thread_id) = fork.get("threadId").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(run_id) = fork.get("runId").and_then(Value::as_str) else {
        return Ok(());
    };
    tx.execute(
        "UPDATE orchestration_v2_projection_threads
         SET fork_run_ids_json = (
           SELECT json_group_array(run_id)
           FROM orchestration_v2_projection_runs
           WHERE thread_id = ?1
             AND ordinal <= (
               SELECT ordinal FROM orchestration_v2_projection_runs
               WHERE thread_id = ?1 AND run_id = ?2
             )
             AND status <> 'rolled_back'
         )
         WHERE thread_id = ?3 AND fork_run_ids_json IS NULL",
        rusqlite::params![
            source_thread_id,
            run_id,
            string_field(payload, event, "id")?
        ],
    )?;
    Ok(())
}

/// `keepRecordedRunField` (`ProjectionStore.ts`): on conflict, keep the stored value at `path`
/// when the new payload lacks the key. The paths are constants, never user input.
fn keep_recorded_run_field(payload_sql: &str, path: &str) -> String {
    format!(
        "CASE
           WHEN json_type(excluded.payload_json, '{path}') IS NULL
             AND json_type(orchestration_v2_projection_runs.payload_json, '{path}') IS NOT NULL
           THEN json_set(
             {payload_sql},
             '{path}',
             orchestration_v2_projection_runs.payload_json -> '{path}'
           )
           ELSE {payload_sql}
         END"
    )
}

/// `keepRecordedRunOutput` (`ProjectionStore.ts`): only a submission sets the output; a lifecycle
/// write carries it as it was when read.
fn keep_recorded_run_output(payload_sql: &str) -> String {
    format!(
        "CASE
           WHEN json_type(orchestration_v2_projection_runs.payload_json, '$.output') IS NOT NULL
           THEN json_set(
             {payload_sql},
             '$.output',
             json_extract(orchestration_v2_projection_runs.payload_json, '$.output')
           )
           ELSE {payload_sql}
         END"
    )
}

fn apply_run(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    let preserved = keep_recorded_run_output(&keep_recorded_run_field(
        &keep_recorded_run_field(
            &keep_recorded_run_field("excluded.payload_json", "$.delegatedCompletion"),
            "$.restartCancelledBackgroundWork",
        ),
        "$.explicitQueue",
    ));
    let sql = format!(
        "INSERT INTO orchestration_v2_projection_runs (
           run_id, thread_id, ordinal, provider, provider_instance_id, provider_thread_id,
           status, requested_at, completed_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(run_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           ordinal = excluded.ordinal,
           provider = excluded.provider,
           provider_instance_id = excluded.provider_instance_id,
           provider_thread_id = excluded.provider_thread_id,
           status = excluded.status,
           requested_at = excluded.requested_at,
           completed_at = excluded.completed_at,
           payload_json = {preserved}",
    );
    tx.execute(
        &sql,
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            ordinal_field(payload, event)?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "providerInstanceId")?,
            optional_string(payload, event, "providerThreadId")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "requestedAt")?,
            optional_string(payload, event, "completedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_run_attempt(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_run_attempts (
           attempt_id, thread_id, run_id, attempt_ordinal, root_node_id, provider,
           provider_instance_id, provider_thread_id, provider_turn_id, status, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(attempt_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           attempt_ordinal = excluded.attempt_ordinal,
           root_node_id = excluded.root_node_id,
           provider = excluded.provider,
           provider_instance_id = excluded.provider_instance_id,
           provider_thread_id = excluded.provider_thread_id,
           provider_turn_id = excluded.provider_turn_id,
           status = excluded.status,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            event.thread_id,
            string_field(payload, event, "runId")?,
            int_field(payload, event, "attemptOrdinal")?,
            string_field(payload, event, "rootNodeId")?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "providerThreadId")?,
            optional_string(payload, event, "providerTurnId")?,
            string_field(payload, event, "status")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_node(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_nodes (
           node_id, thread_id, run_id, parent_node_id, root_node_id, kind, status,
           provider_thread_id, provider_turn_id, started_at, completed_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(node_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           parent_node_id = excluded.parent_node_id,
           root_node_id = excluded.root_node_id,
           kind = excluded.kind,
           status = excluded.status,
           provider_thread_id = excluded.provider_thread_id,
           provider_turn_id = excluded.provider_turn_id,
           started_at = excluded.started_at,
           completed_at = excluded.completed_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            optional_string(payload, event, "parentNodeId")?,
            string_field(payload, event, "rootNodeId")?,
            string_field(payload, event, "kind")?,
            string_field(payload, event, "status")?,
            optional_string(payload, event, "providerThreadId")?,
            optional_string(payload, event, "providerTurnId")?,
            optional_string(payload, event, "startedAt")?,
            optional_string(payload, event, "completedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_checkpoint_scope(
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_checkpoint_scopes (
           scope_id, thread_id, run_id, node_id, provider_thread_id, kind,
           ordinal_within_parent, advances_app_run_count, created_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(scope_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           node_id = excluded.node_id,
           provider_thread_id = excluded.provider_thread_id,
           kind = excluded.kind,
           ordinal_within_parent = excluded.ordinal_within_parent,
           advances_app_run_count = excluded.advances_app_run_count,
           created_at = excluded.created_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            string_field(payload, event, "nodeId")?,
            optional_string(payload, event, "providerThreadId")?,
            string_field(payload, event, "kind")?,
            int_field(payload, event, "ordinalWithinParent")?,
            bool_int(field(payload, event, "advancesAppRunCount")?),
            string_field(payload, event, "createdAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

/// `isQueuedProviderThreadPlaceholder`: a queued provider thread owns no thread yet.
fn is_queued_provider_thread_placeholder(payload: &Value) -> bool {
    let null_field = |name: &str| payload.get(name).is_some_and(Value::is_null);
    payload.get("status").and_then(Value::as_str) == Some("not_loaded")
        && null_field("firstRunOrdinal")
        && null_field("nativeThreadRef")
        && null_field("providerSessionId")
}

fn apply_provider_thread(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload = attribute_pending_background_tasks(payload, tx, event)?;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_provider_threads (
           provider_thread_id, thread_id, owner_node_id, provider, driver,
           provider_instance_id, provider_session_id, status, first_run_ordinal,
           last_run_ordinal, updated_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(provider_thread_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           owner_node_id = excluded.owner_node_id,
           provider = excluded.provider,
           driver = excluded.driver,
           provider_instance_id = excluded.provider_instance_id,
           provider_session_id = excluded.provider_session_id,
           status = excluded.status,
           first_run_ordinal = excluded.first_run_ordinal,
           last_run_ordinal = excluded.last_run_ordinal,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(&payload, event, "id")?,
            optional_string(&payload, event, "appThreadId")?,
            optional_string(&payload, event, "ownerNodeId")?,
            string_field(&payload, event, "providerInstanceId")?,
            optional_string(&payload, event, "driver")?,
            string_field(&payload, event, "providerInstanceId")?,
            optional_string(&payload, event, "providerSessionId")?,
            string_field(&payload, event, "status")?,
            nullable_i64(&payload, event, "firstRunOrdinal")?,
            nullable_i64(&payload, event, "lastRunOrdinal")?,
            string_field(&payload, event, "updatedAt")?,
            payload_json,
        ],
    )?;
    let app_thread_id = optional_string(&payload, event, "appThreadId")?;
    let Some(app_thread_id) =
        app_thread_id.filter(|_| !is_queued_provider_thread_placeholder(&payload))
    else {
        return Ok(());
    };
    let Some(thread_payload) = read_thread_payload_json(tx, &app_thread_id)? else {
        return Ok(());
    };
    let provider_thread_id = string_field(&payload, event, "id")?;
    let updated_at = string_field(&payload, event, "updatedAt")?;
    let mut thread = thread_payload;
    thread.insert(
        "activeProviderThreadId".to_owned(),
        Value::from(provider_thread_id.clone()),
    );
    thread.insert("updatedAt".to_owned(), Value::from(updated_at.clone()));
    tx.execute(
        "UPDATE orchestration_v2_projection_threads
         SET active_provider_thread_id = ?1, updated_at = ?2, payload_json = ?3
         WHERE thread_id = ?4",
        rusqlite::params![
            provider_thread_id,
            updated_at,
            Value::Object(thread).to_string(),
            app_thread_id,
        ],
    )?;
    Ok(())
}

/// Adapters resend whole rosters without runs, so a task keeps the run it first appeared under.
fn attribute_pending_background_tasks(
    payload: &Value,
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<Value, ProjectionError> {
    let Some(tasks) = payload
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
    else {
        return Ok(payload.clone());
    };
    let unattributed = tasks
        .iter()
        .any(|task| task.get("runId").is_none_or(Value::is_null));
    if !unattributed {
        return Ok(payload.clone());
    }
    let known = tx
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads
             WHERE provider_thread_id = ?1 LIMIT 1",
            rusqlite::params![
                field(payload, event, "id")?
                    .as_str()
                    .ok_or_else(|| missing(event, "id"))?
            ],
            |row| row.get::<_, String>(0),
        )
        .ok();
    let mut by_task_id: Vec<(String, Option<String>)> = Vec::new();
    let previous = known.as_deref().and_then(|json| {
        serde_json::from_str::<Value>(json)
            .ok()
            .and_then(|payload| payload.get("pendingBackgroundTasks").cloned())
    });
    if let Some(Value::Array(previous_tasks)) = previous {
        for task in previous_tasks {
            if let Some(task_id) = task.get("taskId").and_then(Value::as_str) {
                let run_id = task.get("runId").and_then(Value::as_str).map(str::to_owned);
                by_task_id.push((task_id.to_owned(), run_id));
            }
        }
    }
    let next_tasks = tasks
        .iter()
        .map(|task| {
            let owner = task
                .get("runId")
                .and_then(Value::as_str)
                .or(by_task_id.iter().find_map(|(task_id, run_id)| {
                    (task.get("taskId").and_then(Value::as_str) == Some(task_id.as_str()))
                        .then_some(run_id.as_deref())?
                }))
                .or(event.run_id.as_deref());
            match owner {
                Some(owner) => {
                    let mut next = task.clone();
                    if let Some(object) = next.as_object_mut() {
                        object.insert("runId".to_owned(), Value::from(owner));
                    }
                    next
                }
                None => task.clone(),
            }
        })
        .collect::<Vec<Value>>();
    let mut next = payload.clone();
    if let Some(object) = next.as_object_mut() {
        object.insert(
            "pendingBackgroundTasks".to_owned(),
            Value::Array(next_tasks),
        );
    }
    Ok(next)
}

/// The thread row's `payload_json`, when the thread exists.
fn read_thread_payload_json(
    tx: &Transaction<'_>,
    thread_id: &str,
) -> Result<Option<Map<String, Value>>, ProjectionError> {
    let payload_json: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            rusqlite::params![thread_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(payload_json) = payload_json else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(&payload_json)?;
    Ok(payload.as_object().cloned())
}

/// `thread.visit-recorded` rewrites the thread row from what it reads, as `thread.visited` does.
fn apply_thread_visit_recorded(
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    let Some(mut thread) = read_thread_payload_json(tx, &event.thread_id)? else {
        return Ok(());
    };
    thread.insert(
        "lastVisitedAt".to_owned(),
        field(&event.payload, event, "lastVisitedAt")?.clone(),
    );
    if let Some(opens) = event.payload.get("opens") {
        thread.insert("opens".to_owned(), opens.clone());
    }
    let mut visit = event.clone();
    visit.kind = "thread.visited".into();
    visit.payload = Value::Object(thread);
    apply_thread(tx, &visit)
}

fn apply_subagent(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    let delivery_state = payload
        .get("completionDelivery")
        .and_then(|delivery| delivery.get("state"))
        .and_then(Value::as_str);
    tx.execute(
        "INSERT INTO orchestration_v2_projection_subagents (
           subagent_id, thread_id, run_id, parent_node_id, provider, driver,
           provider_instance_id, provider_thread_id, child_thread_id, origin, status,
           started_at, completed_at, updated_at, completion_delivery_state, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT(subagent_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           parent_node_id = excluded.parent_node_id,
           provider = excluded.provider,
           driver = excluded.driver,
           provider_instance_id = excluded.provider_instance_id,
           provider_thread_id = excluded.provider_thread_id,
           child_thread_id = excluded.child_thread_id,
           origin = excluded.origin,
           status = excluded.status,
           started_at = excluded.started_at,
           completed_at = excluded.completed_at,
           updated_at = excluded.updated_at,
           completion_delivery_state = COALESCE(
             excluded.completion_delivery_state,
             orchestration_v2_projection_subagents.completion_delivery_state
           ),
           payload_json = CASE
             WHEN json_type(excluded.payload_json, '$.completionDelivery') IS NULL
               AND json_type(orchestration_v2_projection_subagents.payload_json, '$.completionDelivery') IS NOT NULL
             THEN json_set(
               excluded.payload_json,
               '$.completionDelivery',
               json_extract(
                 orchestration_v2_projection_subagents.payload_json,
                 '$.completionDelivery'
               )
             )
             ELSE excluded.payload_json
           END",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            string_field(payload, event, "parentNodeId")?,
            string_field(payload, event, "providerInstanceId")?,
            optional_string(payload, event, "driver")?,
            string_field(payload, event, "providerInstanceId")?,
            optional_string(payload, event, "providerThreadId")?,
            optional_string(payload, event, "childThreadId")?,
            string_field(payload, event, "origin")?,
            string_field(payload, event, "status")?,
            optional_string(payload, event, "startedAt")?,
            optional_string(payload, event, "completedAt")?,
            string_field(payload, event, "updatedAt")?,
            delivery_state,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_provider_session(
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_provider_sessions (
           provider_session_id, thread_id, provider, driver, provider_instance_id,
           status, updated_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(provider_session_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           provider = excluded.provider,
           driver = excluded.driver,
           provider_instance_id = excluded.provider_instance_id,
           status = excluded.status,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            event.thread_id,
            string_field(payload, event, "providerInstanceId")?,
            optional_string(payload, event, "driver")?,
            string_field(payload, event, "providerInstanceId")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "updatedAt")?,
            payload_json,
        ],
    )?;
    if event.kind == "provider-session.attached" {
        tx.execute(
            "INSERT OR IGNORE INTO orchestration_v2_projection_provider_session_bindings (
               provider_session_id, thread_id
             )
             VALUES (?1, ?2)",
            rusqlite::params![string_field(payload, event, "id")?, event.thread_id,],
        )?;
    }
    Ok(())
}

fn apply_provider_session_detached(
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    tx.execute(
        "DELETE FROM orchestration_v2_projection_provider_session_bindings
         WHERE provider_session_id = ?1 AND thread_id = ?2",
        rusqlite::params![
            string_field(&event.payload, event, "providerSessionId")?,
            event.thread_id,
        ],
    )?;
    Ok(())
}

/// `upsertProviderTurn`'s tokenUsage merge: a resend without usage keeps the stored one.
fn merge_provider_turn_token_usage(
    payload: &Value,
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<Value, ProjectionError> {
    if payload.get("tokenUsage").is_some() {
        return Ok(payload.clone());
    }
    let turn_id = string_field(payload, event, "id")?;
    let stored: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns
             WHERE provider_turn_id = ?1 LIMIT 1",
            rusqlite::params![turn_id],
            |row| row.get(0),
        )
        .ok();
    let Some(stored) = stored else {
        return Ok(payload.clone());
    };
    let stored: Value = serde_json::from_str(&stored)?;
    let Some(usage) = stored.get("tokenUsage").filter(|usage| !usage.is_null()) else {
        return Ok(payload.clone());
    };
    let mut merged = payload.clone();
    if let Some(object) = merged.as_object_mut() {
        object.insert("tokenUsage".to_owned(), usage.clone());
    }
    Ok(merged)
}

fn apply_provider_turn(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = merge_provider_turn_token_usage(&event.payload, tx, event)?;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_provider_turns (
           provider_turn_id, thread_id, provider_thread_id, node_id, run_attempt_id,
           ordinal, status, started_at, completed_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(provider_turn_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           provider_thread_id = excluded.provider_thread_id,
           node_id = excluded.node_id,
           run_attempt_id = excluded.run_attempt_id,
           ordinal = excluded.ordinal,
           status = excluded.status,
           started_at = excluded.started_at,
           completed_at = excluded.completed_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(&payload, event, "id")?,
            event.thread_id,
            string_field(&payload, event, "providerThreadId")?,
            string_field(&payload, event, "nodeId")?,
            optional_string(&payload, event, "runAttemptId")?,
            int_field(&payload, event, "ordinal")?,
            string_field(&payload, event, "status")?,
            optional_string(&payload, event, "startedAt")?,
            optional_string(&payload, event, "completedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_runtime_request(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_runtime_requests (
           runtime_request_id, thread_id, node_id, provider_turn_id, kind, status,
           created_at, resolved_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(runtime_request_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           node_id = excluded.node_id,
           provider_turn_id = excluded.provider_turn_id,
           kind = excluded.kind,
           status = excluded.status,
           created_at = excluded.created_at,
           resolved_at = excluded.resolved_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            event.thread_id,
            string_field(payload, event, "nodeId")?,
            optional_string(payload, event, "providerTurnId")?,
            string_field(payload, event, "kind")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "createdAt")?,
            optional_string(payload, event, "resolvedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_plan(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_plans (
           plan_id, thread_id, run_id, node_id, kind, status, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(plan_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           node_id = excluded.node_id,
           kind = excluded.kind,
           status = excluded.status,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            string_field(payload, event, "nodeId")?,
            string_field(payload, event, "kind")?,
            string_field(payload, event, "status")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_checkpoint(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_checkpoints (
           checkpoint_id, thread_id, scope_id, run_id, node_id, ordinal_within_scope,
           app_run_ordinal, status, captured_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(checkpoint_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           scope_id = excluded.scope_id,
           run_id = excluded.run_id,
           node_id = excluded.node_id,
           ordinal_within_scope = excluded.ordinal_within_scope,
           app_run_ordinal = excluded.app_run_ordinal,
           status = excluded.status,
           captured_at = excluded.captured_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            string_field(payload, event, "scopeId")?,
            optional_string(payload, event, "runId")?,
            string_field(payload, event, "nodeId")?,
            int_field(payload, event, "ordinalWithinScope")?,
            nullable_i64(payload, event, "appRunOrdinal")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "capturedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_context_handoff(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_context_handoffs (
           context_handoff_id, thread_id, target_run_id, to_provider_thread_id, strategy,
           status, updated_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(context_handoff_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           target_run_id = excluded.target_run_id,
           to_provider_thread_id = excluded.to_provider_thread_id,
           strategy = excluded.strategy,
           status = excluded.status,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            string_field(payload, event, "targetRunId")?,
            string_field(payload, event, "toProviderThreadId")?,
            string_field(payload, event, "strategy")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "updatedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

fn apply_context_transfer(
    tx: &Transaction<'_>,
    event: &DomainEvent,
) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_context_transfers (
           context_transfer_id, source_thread_id, target_thread_id, target_run_id, type,
           status, updated_at, payload_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(context_transfer_id)
         DO UPDATE SET
           source_thread_id = excluded.source_thread_id,
           target_thread_id = excluded.target_thread_id,
           target_run_id = excluded.target_run_id,
           type = excluded.type,
           status = excluded.status,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "sourceThreadId")?,
            string_field(payload, event, "targetThreadId")?,
            optional_string(payload, event, "targetRunId")?,
            string_field(payload, event, "type")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "updatedAt")?,
            payload_json,
        ],
    )?;
    Ok(())
}

/// `run.background-work-cancelled` and `run.output-submitted` patch one payload field on the run.
fn apply_run_payload_patch(
    tx: &Transaction<'_>,
    event: &DomainEvent,
    key: &str,
) -> Result<(), ProjectionError> {
    let value = field(&event.payload, event, "runId")?
        .as_str()
        .ok_or_else(|| missing(event, "runId"))?;
    let patched = field(&event.payload, event, key)?.to_string();
    let sql = format!(
        "UPDATE orchestration_v2_projection_runs
         SET payload_json = json_set(payload_json, '$.{key}', json(?1))
         WHERE run_id = ?2 AND thread_id = ?3"
    );
    tx.execute(&sql, rusqlite::params![patched, value, event.thread_id])?;
    Ok(())
}

fn apply_message(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    let text = field(payload, event, "text")?.as_str().unwrap_or_default();
    tx.execute(
        "INSERT INTO orchestration_v2_projection_messages (
           message_id, thread_id, run_id, node_id, role, streaming, created_at, updated_at,
           payload_json, search_text
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(message_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           node_id = excluded.node_id,
           role = excluded.role,
           streaming = excluded.streaming,
           created_at = excluded.created_at,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json,
           search_text = excluded.search_text",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            optional_string(payload, event, "nodeId")?,
            string_field(payload, event, "role")?,
            bool_int(field(payload, event, "streaming")?),
            string_field(payload, event, "createdAt")?,
            string_field(payload, event, "updatedAt")?,
            payload_json,
            readable_search_text(text),
        ],
    )?;
    Ok(())
}

fn apply_turn_item(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    let inline = payload.get("type").and_then(Value::as_str) == Some("dynamic_tool")
        && inline_work_output(&payload_json);
    tx.execute(
        "INSERT INTO orchestration_v2_projection_turn_items (
           turn_item_id, thread_id, run_id, node_id, provider_thread_id, provider_turn_id,
           parent_item_id, ordinal, type, status, updated_at, payload_json, inline_work_output
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(turn_item_id)
         DO UPDATE SET
           thread_id = excluded.thread_id,
           run_id = excluded.run_id,
           node_id = excluded.node_id,
           provider_thread_id = excluded.provider_thread_id,
           provider_turn_id = excluded.provider_turn_id,
           parent_item_id = excluded.parent_item_id,
           ordinal = excluded.ordinal,
           type = excluded.type,
           status = excluded.status,
           updated_at = excluded.updated_at,
           payload_json = excluded.payload_json,
           inline_work_output = excluded.inline_work_output",
        rusqlite::params![
            string_field(payload, event, "id")?,
            string_field(payload, event, "threadId")?,
            optional_string(payload, event, "runId")?,
            optional_string(payload, event, "nodeId")?,
            optional_string(payload, event, "providerThreadId")?,
            optional_string(payload, event, "providerTurnId")?,
            optional_string(payload, event, "parentItemId")?,
            ordinal_field(payload, event)?,
            string_field(payload, event, "type")?,
            string_field(payload, event, "status")?,
            string_field(payload, event, "updatedAt")?,
            payload_json,
            i64::from(inline),
        ],
    )?;
    Ok(())
}

/// `INLINE_WORK_OUTPUT` (`ProjectionStore.ts`): output the client renders inline.
static INLINE_WORK_OUTPUT: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"(?i)htmlRender|t3McpApp|"viewedImagePath"|sentMessage"#));

/// `TOOL_NAME_PREFIX`: where a dynamic tool payload names its tool.
static TOOL_NAME_PREFIX: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"(?i)"toolName":\""#));

/// `INLINE_TOOL_NAME`: a delegated task or a message sent to the user, any separator.
static INLINE_TOOL_NAME: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"(?is)(?:delegate.task|send.to.user)\""#));

/// Mirrors migration 095's LIKE backfill predicate for inline-rendered dynamic tool output.
/// `MCP_APP_OUTPUT_KEY` is `t3McpApp` (`packages/shared/src/mcpApp.ts`).
fn inline_work_output(payload_json: &str) -> bool {
    // reason: every pattern below is a literal, so a failed compile is a typo a unit test catches.
    let (Ok(output), Ok(prefix), Ok(tool_name)) = (
        INLINE_WORK_OUTPUT.as_ref(),
        TOOL_NAME_PREFIX.as_ref(),
        INLINE_TOOL_NAME.as_ref(),
    ) else {
        return false;
    };
    if output.is_match(payload_json) {
        return true;
    }
    let Some(found) = prefix.find(payload_json) else {
        return false;
    };
    // The prefix is ASCII, so `found.end()` is a char boundary; TS slices the same way.
    tool_name.is_match(&payload_json[found.end()..])
}

/// Bumps a thread row's `updated_at` and its payload's `updatedAt` to the event instant.
/// The `OrchestrationV2ConversationMessage` field order, which the wire codec's encoder writes
/// into `payload_json`. Creation fields come first, then the message's own fields.
const MESSAGE_PAYLOAD_KEYS: [&str; 21] = [
    "notification",
    "createdBy",
    "creationSource",
    "scheduledTaskId",
    "followsThreadSelection",
    "senderThreadId",
    "linkedSender",
    "idleCompaction",
    "workflowScript",
    "id",
    "threadId",
    "runId",
    "nodeId",
    "role",
    "text",
    "context",
    "attachments",
    "streaming",
    "createdAt",
    "updatedAt",
    "delegatedCompletion",
];

/// Writes a payload the way the wire codec encodes it for `kind`, key order included.
// reason: the codec's decoder drops unknown fields, so ordering by the schema's declaration is
// faithful; a key the table does not know keeps its incoming order at the end.
#[must_use]
pub fn canonical_payload(kind: &str, payload: &Value) -> Value {
    if kind != "message.updated" {
        return payload.clone();
    }
    let Some(object) = payload.as_object() else {
        return payload.clone();
    };
    let mut ordered = Map::new();
    for key in MESSAGE_PAYLOAD_KEYS {
        if let Some(value) = object.get(key) {
            ordered.insert((*key).to_owned(), value.clone());
        }
    }
    for (key, value) in object {
        if !MESSAGE_PAYLOAD_KEYS.contains(&key.as_str()) {
            ordered.insert(key.clone(), value.clone());
        }
    }
    Value::Object(ordered)
}

pub fn touch_thread(
    tx: &Transaction<'_>,
    thread_id: &str,
    occurred_at: &str,
) -> Result<(), ProjectionError> {
    tx.execute(
        "UPDATE orchestration_v2_projection_threads
         SET updated_at = ?1, payload_json = json_set(payload_json, '$.updatedAt', ?1)
         WHERE thread_id = ?2",
        rusqlite::params![occurred_at, thread_id],
    )?;
    Ok(())
}

/// Allocates the position a turn item keeps or takes inside its run's ordinal range.
///
/// Returns the item's existing position when one already lies inside the range.
pub fn allocate_turn_item_position(
    tx: &Transaction<'_>,
    thread_id: &str,
    turn_item_id: &str,
    run_id: Option<&str>,
    run_ordinal: Option<i64>,
    keep_existing: bool,
    move_to_end: bool,
) -> Result<i64, ProjectionError> {
    let existing = tx
        .prepare(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(rusqlite::params![thread_id, turn_item_id], |row| {
            row.get::<_, i64>(0)
        })
        .ok();
    let stored_run_ordinal = match (run_id, run_ordinal) {
        (Some(id), None) => tx
            .prepare(
                "SELECT ordinal FROM orchestration_v2_projection_runs
                 WHERE thread_id = ?1 AND run_id = ?2 LIMIT 1",
            )?
            .query_row(rusqlite::params![thread_id, id], |row| row.get::<_, i64>(0))
            .ok(),
        _ => None,
    };
    let run_ordinal = run_ordinal.or(stored_run_ordinal);
    let lower_bound = run_ordinal.map_or(0, |ordinal| ordinal.saturating_mul(1_000_000));
    let upper_bound = run_ordinal.map_or(999_999i64, |value| value * 1_000_000 + 999_999);
    if let Some(current) = existing {
        if !move_to_end
            && (keep_existing
                || run_ordinal.is_none()
                || (lower_bound..=upper_bound).contains(&current))
        {
            return Ok(current);
        }
        tx.execute(
            "UPDATE orchestration_v2_turn_item_positions
             SET ordinal = (
               SELECT CASE
                 WHEN MAX(ordinal) = ?1 THEN ?1
                 ELSE COALESCE(MAX(ordinal), ?2) + 1
               END
               FROM orchestration_v2_turn_item_positions
               WHERE thread_id = ?3 AND ordinal >= ?2 AND ordinal <= ?4
             )
             WHERE thread_id = ?3 AND turn_item_id = ?5",
            rusqlite::params![current, lower_bound, thread_id, upper_bound, turn_item_id],
        )?;
    } else {
        tx.execute(
            "INSERT INTO orchestration_v2_turn_item_positions (thread_id, turn_item_id, ordinal)
             SELECT ?1, ?2, COALESCE(MAX(ordinal), ?3) + 1
             FROM orchestration_v2_turn_item_positions
             WHERE thread_id = ?1 AND ordinal >= ?3 AND ordinal <= ?4
             ON CONFLICT(thread_id, turn_item_id) DO NOTHING",
            rusqlite::params![thread_id, turn_item_id, lower_bound, upper_bound],
        )?;
    }
    tx.prepare(
        "SELECT ordinal FROM orchestration_v2_turn_item_positions
         WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
    )?
    .query_row(rusqlite::params![thread_id, turn_item_id], |row| {
        row.get::<_, i64>(0)
    })
    .map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => ProjectionError::PositionMissing {
            turn_item_id: turn_item_id.to_owned(),
        },
        other => ProjectionError::Sqlite(other),
    })
}

/// Replaces a turn item payload's `ordinal` with the allocated position, keeping key order.
#[must_use]
pub fn with_ordinal(payload: &Value, ordinal: i64) -> Value {
    let Some(object) = payload.as_object() else {
        return payload.clone();
    };
    let mut next = Map::with_capacity(object.len());
    for (key, value) in object {
        next.insert(
            key.clone(),
            if key == "ordinal" {
                Value::from(ordinal)
            } else {
                value.clone()
            },
        );
    }
    // `{ ...item, ordinal }` appends the key when the item carries none.
    if !next.contains_key("ordinal") {
        next.insert("ordinal".to_owned(), Value::from(ordinal));
    }
    Value::Object(next)
}

/// `CITATION_LINK` (`packages/shared/src/assistantCitations.ts`): one assistant quote link.
/// The TS pattern bounds the href with `{1,MAX}`; `parse_citation_href` bounds it by length, and
/// this engine needs no bound to stay linear, so the class is unbounded here.
static CITATION_LINK: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\[Assistant quote\]\((t3-citation://v1/[^\s)]+)\)"));

/// `MARKDOWN_LINK` (`messageSearchIndex.ts`): a link or image the label decodes to.
static MARKDOWN_LINK: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        // The same language as TypeScript's `/g` pattern; `regex` needs `[` escaped inside a class.
        r#"(!?\[)((?:[^\[\]\n]|\[[^\[\]\n]*\])*)(\]\((?:<(?:\\.|[^<>\\\n])*>|(?:\\\S|[^()\s\\]|\([^()\s]*\))*)(?:[ \t]+(?:"[^"\n]*"|'[^'\n]*'|\((?:\\.|[^()\\\n])*\)))?[ \t]*\))"#,
    )
});

/// The label escapes `readableSearchText` decodes: `\\`, `\*`, `\_`, `\~`, `\&`, `&#91;`, `&#93;`.
static LABEL_ESCAPES: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\\([\\*_~&])|&#9(1|3);"));

/// `^(1|16)$`: a citation offset's encoded shape.
static CITATION_OFFSET: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"^\d{1,16}$"));

const CITATION_HREF_PREFIX: &str = "t3-citation://v1/";
/// `MAX_CITATION_HREF_LENGTH`: the encoded href the citation codec accepts.
const MAX_CITATION_HREF_LENGTH: usize = 9 * (8_000 + 8_000 + 3 * 4_096 + 2 * 32) + 1_000;

/// `decodeURIComponent`: `%XX` triples become UTF-8, a malformed sequence is an error.
/// One hex digit's value, or `None` when the byte is not a hex digit.
fn hex_byte(byte: u8) -> Option<u8> {
    let digit = char::from(byte).to_digit(16)?;
    u8::try_from(digit).ok()
}

fn percent_bytes(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            decoded.push(hex_byte(*hex.first()?)? * 16 + hex_byte(*hex.get(1)?)?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    Some(decoded)
}

/// `decodeURIComponent`: `%XX` triples become UTF-8, a malformed sequence is an error.
fn decode_uri_component(text: &str) -> Option<String> {
    String::from_utf8(percent_bytes(text)?).ok()
}

/// What `URLSearchParams` returns: `+` is a space and a malformed escape becomes U+FFFD.
fn decode_search_param(text: &str) -> String {
    let bytes = text.replace('+', " ").into_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }
        let Some(hex) = bytes.get(index + 1..index + 3) else {
            // reason: an escape needs two hex digits, so a trailing `%` can only start one escape.
            decoded.extend_from_slice(&[0xEF, 0xBF, 0xBD]);
            decoded.push(bytes[index]);
            index += 1;
            continue;
        };
        if let (Some(high), Some(low)) = (hex_byte(hex[0]), hex_byte(hex[1])) {
            decoded.push(high * 16 + low);
            index += 3;
        } else {
            decoded.extend_from_slice(&[0xEF, 0xBF, 0xBD]);
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// One decoded citation: `parseAssistantCitationHref`'s success value, minus its unused ids.
struct Citation {
    text: String,
    comment: Option<String>,
}

fn is_max_length(value: &str, max: usize) -> bool {
    t3_contracts::js::js_length(value) <= max
}

/// `parseAssistantCitationHref`: null when the href is not a citation the codec accepts.
fn parse_citation_href(href: &str) -> Option<Citation> {
    if !href.starts_with(CITATION_HREF_PREFIX)
        || t3_contracts::js::js_length(href) > MAX_CITATION_HREF_LENGTH
    {
        return None;
    }
    let url = Url::parse(href).ok()?;
    // URL canonicalizes "." and ".." path segments, which are valid ids, so the raw text is split.
    let raw = &href[CITATION_HREF_PREFIX.len()..];
    let path = raw.split_once('?').map_or(raw, |(path, _)| path);
    let parts: Vec<&str> = path.split('/').collect();
    if url.scheme() != "t3-citation"
        || url.host_str() != Some("v1")
        || parts.len() != 3
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let decoded_parts = parts
        .iter()
        .map(|part| decode_uri_component(part))
        .collect::<Option<Vec<String>>>()?;
    if decoded_parts.iter().any(|part| !is_max_length(part, 4_096)) {
        return None;
    }
    // `URLSearchParams` splits the query itself, so a `+` or a stray `%` keeps its TS meaning.
    let query: Vec<(String, String)> = url
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (decode_search_param(key), decode_search_param(value)),
            None => (decode_search_param(pair), String::new()),
        })
        .collect();
    let required = ["text", "start", "end", "prefix", "suffix"];
    let comment = query
        .iter()
        .find(|(key, _)| key == "comment")
        .map(|(_, value)| value.clone());
    let distinct = query.iter().fold(Vec::<&str>::new(), |mut keys, (key, _)| {
        if !keys.contains(&key.as_str()) {
            keys.push(key.as_str());
        }
        keys
    });
    if distinct.len() != required.len() + usize::from(comment.is_some())
        || required
            .iter()
            .any(|key| query.iter().filter(|(other, _)| other == key).count() != 1)
    {
        return None;
    }
    let value_of = |key: &str| {
        query
            .iter()
            .find(|(other, _)| other == key)
            .map_or_else(String::new, |(_, value)| value.clone())
    };
    let start = value_of("start");
    let end = value_of("end");
    let Ok(digits) = CITATION_OFFSET.as_ref() else {
        return None;
    };
    if !digits.is_match(&start) || !digits.is_match(&end) {
        return None;
    }
    let text = value_of("text");
    if text.is_empty() || !is_max_length(&text, 8_000) {
        return None;
    }
    let comment = comment.filter(|comment| is_max_length(comment, 8_000));
    for key in ["prefix", "suffix"] {
        if !is_max_length(&value_of(key), 32) {
            return None;
        }
    }
    let start: u64 = start.parse().ok()?;
    let end: u64 = end.parse().ok()?;
    if end <= start || t3_contracts::js::js_trim(&text).is_empty() {
        return None;
    }
    Some(Citation { text, comment })
}

/// `assistantCitationsToPlainText`: each quote link becomes its words and comment.
fn assistant_citations_to_plain_text(text: &str) -> String {
    let Ok(link) = CITATION_LINK.as_ref() else {
        return text.to_owned();
    };
    link.replace_all(text, |found: &regex::Captures| {
        let source = found.get(0).map_or("", |part| part.as_str());
        let href = found.get(1).map_or("", |part| part.as_str());
        match parse_citation_href(href) {
            Some(citation) => match citation.comment {
                Some(comment) => format!("{}\nComment: {comment}", citation.text),
                None => citation.text,
            },
            None => source.to_owned(),
        }
    })
    .into_owned()
}

/// What `search_text` holds: the text as it reads, or `None` when that is the stored text.
#[must_use]
pub fn readable_search_text(text: &str) -> Option<String> {
    // reason: every pattern below is a literal, so a failed compile is a typo a unit test catches.
    let (Ok(link), Ok(escapes)) = (MARKDOWN_LINK.as_ref(), LABEL_ESCAPES.as_ref()) else {
        return None;
    };
    let readable = assistant_citations_to_plain_text(text);
    let readable = link
        .replace_all(&readable, |found: &regex::Captures| {
            let whole = found.get(0).map_or("", |part| part.as_str());
            let label = found.get(2).map_or("", |part| part.as_str());
            let decoded = escapes.replace_all(label, |one: &regex::Captures| {
                one.get(1)
                    .map_or_else(
                        || {
                            if one.get(2).is_some_and(|code| code.as_str() == "1") {
                                "["
                            } else {
                                "]"
                            }
                        },
                        |escaped| escaped.as_str(),
                    )
                    .to_owned()
            });
            if decoded.as_bytes() == label.as_bytes() {
                whole.to_owned()
            } else {
                decoded.into_owned()
            }
        })
        .into_owned();
    if readable == text {
        None
    } else {
        Some(readable)
    }
}

#[cfg(test)]
mod tests {
    // reason: tests may panic on an unexpected SQLite or fixture failure.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use rusqlite::Connection;
    use serde_json::{Value, json};

    use super::{allocate_turn_item_position, inline_work_output, readable_search_text};

    fn database(dir: &std::path::Path) -> Connection {
        let target = dir.join("reference_statev2.sqlite");
        if target.exists() {
            return Connection::open(&target).unwrap();
        }
        std::fs::copy(
            t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite"),
            &target,
        )
        .unwrap();
        Connection::open(&target).unwrap()
    }

    fn position(conn: &Connection, thread_id: &str, turn_item_id: &str) -> i64 {
        conn.query_row(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions
             WHERE thread_id = ?1 AND turn_item_id = ?2",
            rusqlite::params![thread_id, turn_item_id],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    }

    fn seed_position(dir: &std::path::Path, thread_id: &str, item_id: &str, ordinal: i64) {
        conn_insert(dir, thread_id, item_id, ordinal);
    }

    fn conn_insert(dir: &std::path::Path, thread_id: &str, item_id: &str, ordinal: i64) {
        let conn = database(dir);
        conn.execute(
            "INSERT OR REPLACE INTO orchestration_v2_turn_item_positions
             (thread_id, turn_item_id, ordinal) VALUES (?1, ?2, ?3)",
            rusqlite::params![thread_id, item_id, ordinal],
        )
        .unwrap();
    }

    fn seed_run(dir: &std::path::Path, thread_id: &str, run_id: &str, ordinal: i64) {
        let conn = database(dir);
        conn.execute(
            "INSERT OR REPLACE INTO orchestration_v2_projection_runs
             (run_id, thread_id, ordinal, provider, status, requested_at, payload_json)
             VALUES (?1, ?2, ?3, 'codex', 'running', '2026-01-01T00:00:00.000Z', '{}')",
            rusqlite::params![run_id, thread_id, ordinal],
        )
        .unwrap();
    }

    fn stored_position(
        dir: &std::path::Path,
        thread_id: &str,
        run_id: Option<&str>,
        run_ordinal: Option<i64>,
        keep_existing: bool,
        move_to_end: bool,
    ) -> i64 {
        let mut conn = database(dir);
        let tx = conn.transaction().unwrap();
        let ordinal = allocate_turn_item_position(
            &tx,
            thread_id,
            "item:1",
            run_id,
            run_ordinal,
            keep_existing,
            move_to_end,
        )
        .unwrap();
        tx.commit().unwrap();
        ordinal
    }

    #[test]
    fn a_pending_item_keeps_a_position_outside_its_runs_range() {
        let dir = tempfile::tempdir().unwrap();
        seed_position(dir.path(), "sink-position", "item:1", 5);
        assert_eq!(
            stored_position(
                dir.path(),
                "sink-position",
                Some("run:3"),
                Some(3),
                true,
                false
            ),
            5,
            "a pending item never moves"
        );
        assert_eq!(position_ref(&dir, "sink-position", "item:1"), 5);
    }

    fn position_ref(dir: &tempfile::TempDir, thread_id: &str, item_id: &str) -> i64 {
        let conn = Connection::open(dir.path().join("reference_statev2.sqlite")).unwrap();
        position(&conn, thread_id, item_id)
    }

    #[test]
    fn a_settled_item_outside_its_runs_range_moves_into_it() {
        let dir = tempfile::tempdir().unwrap();
        seed_position(dir.path(), "sink-position", "item:2", 5);
        assert_eq!(
            stored_position(
                dir.path(),
                "sink-position",
                Some("run:3"),
                Some(3),
                false,
                false
            ),
            3_000_001,
            "the first free slot in the run's own range"
        );
    }

    #[test]
    fn a_move_to_end_always_reallocates() {
        let dir = tempfile::tempdir().unwrap();
        seed_position(dir.path(), "sink-position", "item:3", 5);
        let ordinal = stored_position(
            dir.path(),
            "sink-position",
            Some("run:3"),
            Some(3),
            true,
            true,
        );
        assert!(
            (3_000_001..=3_999_999).contains(&ordinal),
            "moving to the end leaves the old range: {ordinal}"
        );
    }

    #[test]
    fn a_sink_write_takes_the_run_from_the_payload_and_not_the_envelope() {
        let dir = tempfile::tempdir().unwrap();
        seed_run(dir.path(), "sink-position", "run:2", 2);
        let mut conn = database(dir.path());
        let event = json!({
            "id": "event:sink:turn-item",
            "type": "turn-item.updated",
            "threadId": "sink-position",
            "runId": "run:other",
            "occurredAt": "2026-01-01T00:00:41.000Z",
            "payload": {
                "id": "item:9",
                "threadId": "sink-position",
                "runId": "run:2",
                "type": "assistant-message",
                "status": "complete",
                "nodeId": null,
                "providerThreadId": null,
                "providerTurnId": null,
                "parentItemId": null,
                "updatedAt": "2026-01-01T00:00:41.000Z",
            }
        });
        crate::event_sink::write(&mut conn, &[event], "2026-01-01T00:00:41.000Z").unwrap();
        let ordinal = position_ref(&dir, "sink-position", "item:9");
        assert!(
            (2_000_000..=2_999_999).contains(&ordinal),
            "the item landed outside run 2's range: {ordinal}"
        );
    }

    /// A whole app thread payload, since the thread writer reads its columns from the payload.
    fn thread_payload(thread_id: &str, pull_requests: &Value) -> Value {
        let at = "2026-01-01T00:00:00.000Z";
        json!({
            "createdBy": "user",
            "creationSource": "web",
            "id": thread_id,
            "projectId": "project-alpha",
            "title": "Sink thread",
            "providerInstanceId": "codex",
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "activeProviderThreadId": null,
            "lineage": {
                "parentThreadId": null,
                "relationshipToParent": null,
                "rootThreadId": thread_id,
            },
            "pullRequests": pull_requests.clone(),
            "createdAt": at,
            "updatedAt": at,
            "archivedAt": null,
            "deletedAt": null,
        })
    }

    /// The thread row a `thread.created` would leave, written directly so the test stays on topic.
    fn write_thread(conn: &mut rusqlite::Connection, payload: &Value) {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (
               thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
               created_at, updated_at, payload_json
             ) VALUES (?1, 'project-alpha', 'Sink thread', 'codex', 'full-access', 'default',
             '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', ?2)",
            rusqlite::params![payload["id"].as_str().unwrap(), payload.to_string()],
        )
        .unwrap();
    }

    fn thread_row(conn: &rusqlite::Connection, thread_id: &str) -> Value {
        conn.query_row(
            "SELECT updated_at, payload_json FROM orchestration_v2_projection_threads
             WHERE thread_id = ?1",
            rusqlite::params![thread_id],
            |row| {
                let updated_at: String = row.get(0).unwrap();
                let payload: String = row.get(1).unwrap();
                Ok(json!({ "updatedAt": updated_at, "payload": payload }))
            },
        )
        .unwrap()
    }

    #[test]
    fn a_visit_rewrites_the_thread_payload_without_touching_updated_at() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(dir.path());
        write_thread(&mut conn, &thread_payload("sink-visit", &json!([])));
        let before = thread_row(&conn, "sink-visit");
        let tx = conn.transaction().unwrap();
        let event: crate::event_sink::DomainEvent = serde_json::from_value(json!({
            "id": "event:sink:visit-recorded",
            "type": "thread.visit-recorded",
            "threadId": "sink-visit",
            "occurredAt": "2026-01-01T00:00:41.000Z",
            "payload": { "lastVisitedAt": "2026-01-01T00:00:50.000Z" }
        }))
        .unwrap();
        crate::projections::apply(&tx, &event).unwrap();
        tx.commit().unwrap();
        let after = thread_row(&conn, "sink-visit");
        assert_eq!(
            after["updatedAt"], before["updatedAt"],
            "a visit touches no clock"
        );
        let payload: Value = serde_json::from_str(after["payload"].as_str().unwrap()).unwrap();
        assert_eq!(payload["lastVisitedAt"], json!("2026-01-01T00:00:50.000Z"));
    }

    #[test]
    fn inline_work_output_matches_the_migration_backfill_predicate() {
        assert!(!inline_work_output(r#"{"kind":"command","command":"ls"}"#));
        assert!(inline_work_output(r#"{"viewedImagePath":"/tmp/a.png"}"#));
        assert!(inline_work_output(r#"{"htmlRender":"<div/>"}"#));
        assert!(inline_work_output(r#"{"SENTMESSAGE":"hello"}"#));
        assert!(inline_work_output(r#"{"toolName":"delegate.task"}"#));
        assert!(inline_work_output(r#"{"toolName":"send_to_user"}"#));
        assert!(!inline_work_output(r#"{"toolName":"shell.exec"}"#));
    }

    #[test]
    fn readable_search_text_returns_none_when_nothing_decodes() {
        assert_eq!(readable_search_text("plain prose"), None);
        assert_eq!(
            readable_search_text("[a link](https://example.com/x)"),
            None,
            "a link whose label needs no escape stores nothing extra"
        );
        assert_eq!(
            readable_search_text("[\\_\\_init\\_\\_.py](file:///a.py)").as_deref(),
            Some("__init__.py"),
            "a file mention's label reads as typed"
        );
    }
}
