//! Projection writers the event sink applies inside its write transaction (lane F2-04).

use rusqlite::Transaction;
use serde_json::{Map, Value};
use thiserror::Error;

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
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

impl ProjectionError {
    /// The TypeScript error tag this variant corresponds to.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::UnsupportedEvent { .. } | Self::MissingField { .. } => {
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
        "message.updated" => apply_message(tx, event)?,
        "turn-item.updated" => apply_turn_item(tx, event)?,
        other => {
            return Err(ProjectionError::UnsupportedEvent {
                event_type: other.to_owned(),
            });
        }
    }
    // Any other event still bumps its thread's `updated_at` to the event's instant.
    if !rewrites_thread_row(&event.kind) {
        touch_thread(tx, &event.thread_id, &event.occurred_at)?;
    }
    Ok(())
}

fn apply_thread(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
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

fn apply_run(tx: &Transaction<'_>, event: &DomainEvent) -> Result<(), ProjectionError> {
    let payload = &event.payload;
    let payload_json = payload.to_string();
    tx.execute(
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
           payload_json = CASE
             WHEN json_type(orchestration_v2_projection_runs.payload_json, '$.output') IS NOT NULL
             THEN json_set(
               CASE
                 WHEN json_type(excluded.payload_json, '$.explicitQueue') IS NULL
                   AND json_type(orchestration_v2_projection_runs.payload_json, '$.explicitQueue') IS NOT NULL
                 THEN json_set(excluded.payload_json, '$.explicitQueue',
                      orchestration_v2_projection_runs.payload_json -> '$.explicitQueue')
                 ELSE excluded.payload_json
               END,
               '$.output',
               json_extract(orchestration_v2_projection_runs.payload_json, '$.output')
             )
             ELSE CASE
               WHEN json_type(excluded.payload_json, '$.explicitQueue') IS NULL
                 AND json_type(orchestration_v2_projection_runs.payload_json, '$.explicitQueue') IS NOT NULL
               THEN json_set(excluded.payload_json, '$.explicitQueue',
                    orchestration_v2_projection_runs.payload_json -> '$.explicitQueue')
               ELSE excluded.payload_json
             END
           END",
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

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// Mirrors migration 095's LIKE backfill predicate for inline-rendered dynamic tool output.
fn inline_work_output(payload_json: &str) -> bool {
    if [
        "htmlRender",
        "t3McpApp",
        "\"viewedImagePath\"",
        "sentMessage",
    ]
    .iter()
    .any(|marker| contains_ignore_ascii_case(payload_json, marker))
    {
        return true;
    }
    let Some(index) = payload_json.to_ascii_lowercase().find("\"toolname\":\"") else {
        return false;
    };
    contains_ignore_ascii_case(
        &payload_json[index + "\"toolName\":\"".len()..],
        "delegate.task",
    ) || contains_ignore_ascii_case(
        &payload_json[index + "\"toolName\":\"".len()..],
        "send.to.user",
    )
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
        if !keep_existing
            && (run_ordinal.is_none() || (lower_bound..=upper_bound).contains(&current))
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
    Value::Object(next)
}

/// Decodes the escapes CommonMark allows inside a link label.
fn decode_label(label: &str) -> String {
    let bytes = label.as_bytes();
    let mut decoded = String::with_capacity(label.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 1 < bytes.len() {
            let escaped = bytes[index + 1] as char;
            if matches!(escaped, '\\' | '*' | '_' | '~' | '&') {
                decoded.push(escaped);
                index += 2;
                continue;
            }
        }
        if label[index..].starts_with("&#91;") {
            decoded.push('[');
            index += 5;
            continue;
        }
        if label[index..].starts_with("&#93;") {
            decoded.push(']');
            index += 5;
            continue;
        }
        let ch = label[index..].chars().next().unwrap_or('?');
        decoded.push(ch);
        index += ch.len_utf8();
    }
    decoded
}

/// Replaces each balanced `[label](url)` with its decoded label, as search reads it.
fn decode_link_labels(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(offset) = rest.find("](") {
        let Some(open) = rest[..offset].rfind('[') else {
            break;
        };
        let body = &rest[open..offset];
        if body.contains(']') || body.contains('\n') {
            break;
        }
        let bytes = rest.as_bytes();
        let mut end = offset + 2;
        while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t' | b')' | b'\n') {
            end += 1;
        }
        if end >= bytes.len() {
            break;
        }
        if bytes[end] == b')' {
            end += 1;
        } else {
            while end < bytes.len() && bytes[end] != b')' {
                end += 1;
            }
            end = (end + 1).min(bytes.len());
        }
        out.push_str(&decode_label(&rest[open..offset]));
        out.push_str("](");
        out.push_str(&rest[offset + 2..end]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// What `search_text` holds: the text as it reads, or `None` when that is the stored text.
#[must_use]
pub fn readable_search_text(text: &str) -> Option<String> {
    let readable = decode_link_labels(text);
    if readable == text {
        None
    } else {
        Some(readable)
    }
}
