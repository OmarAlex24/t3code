//! The transactional OrchestrationV2 event sink: events, receipts, projections and outbox in one
//! `BEGIN IMMEDIATE` (lane F2-04).

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::projections::{self, PROJECTION_SCHEMA_VERSION, ProjectionError};

/// One OrchestrationV2 domain event in the wire JSON codec's shape.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainEvent {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub thread_id: String,
    pub occurred_at: String,
    pub payload: Value,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    #[serde(default)]
    pub raw_event_id: Option<String>,
}

impl DomainEvent {
    /// Decodes one wire event; malformed events fail the whole write.
    pub fn parse(value: &Value) -> Result<Self, EventSinkError> {
        serde_json::from_value(value.clone()).map_err(EventSinkError::Event)
    }

    /// The `metadata_json` the event store records for this event.
    fn metadata(&self) -> Value {
        let mut metadata = Map::new();
        if let Some(run_id) = &self.run_id {
            metadata.insert("runId".to_owned(), Value::from(run_id.clone()));
        }
        if let Some(node_id) = &self.node_id {
            metadata.insert("nodeId".to_owned(), Value::from(node_id.clone()));
        }
        if let Some(driver) = &self.driver {
            metadata.insert("driver".to_owned(), Value::from(driver.clone()));
        }
        if let Some(provider) = &self.provider_instance_id {
            metadata.insert(
                "providerInstanceId".to_owned(),
                Value::from(provider.clone()),
            );
        }
        if let Some(raw) = &self.raw_event_id {
            metadata.insert("rawEventId".to_owned(), Value::from(raw.clone()));
        }
        Value::Object(metadata)
    }
}

/// A command commit the caller describes in wire JSON.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitCommandInput {
    pub command_id: String,
    pub thread_id: String,
    pub command_type: String,
    pub accepted_at: String,
    pub events: Vec<Value>,
    pub effects: Vec<Value>,
}

/// A rejected command's receipt, in wire JSON.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedCommandInput {
    pub command_id: String,
    pub thread_id: String,
    pub command_type: String,
    pub rejected_at: String,
    pub error: String,
}

/// One stored event as the sink reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredEventRef {
    pub sequence: i64,
    pub command_id: Option<String>,
    pub event_id: String,
}

/// A command receipt as `CommandReceiptV2` encodes on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReceipt {
    pub command_id: String,
    pub thread_id: String,
    pub command_type: String,
    pub accepted_at: String,
    pub result_sequence: i64,
    pub status: String,
    pub error: Option<String>,
}

/// What `commitCommand` returns: the receipt, whether this call wrote anything, and its events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitOutcome {
    pub receipt: CommandReceipt,
    pub committed: bool,
    pub stored_events: Vec<StoredEventRef>,
}

impl CommitOutcome {
    /// The outcome as the wire JSON the golden fixture records it.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut outcome = Map::new();
        outcome.insert(
            "receipt".to_owned(),
            serde_json::to_value(&self.receipt).unwrap_or(Value::Null),
        );
        outcome.insert("committed".to_owned(), Value::from(self.committed));
        outcome.insert(
            "storedEvents".to_owned(),
            serde_json::to_value(&self.stored_events).unwrap_or(Value::Array(Vec::new())),
        );
        Value::Object(outcome)
    }
}

/// Anything that can fail while the sink writes one batch.
// reason: the wrapped rusqlite and serde_json errors are neither `PartialEq` nor `Eq`.
#[derive(Debug, Error)]
pub enum EventSinkError {
    #[error("Failed to write {event_count} orchestration V2 event(s).")]
    Write {
        event_count: u64,
        command_id: Option<String>,
        #[source]
        cause: Box<EventSinkError>,
    },
    #[error("Failed to append {event_count} agent orchestration event(s).")]
    Append {
        event_count: u64,
        #[source]
        cause: rusqlite::Error,
    },
    #[error("Command {command_id} produced no orchestration events.")]
    NoEvents { command_id: String },
    #[error("Command receipt {command_id} disappeared during its transaction.")]
    ReceiptMissing { command_id: String },
    #[error(transparent)]
    Projection(#[from] ProjectionError),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("Failed to decode an orchestration V2 event: {0}")]
    Event(#[from] serde_json::Error),
}

impl EventSinkError {
    /// The TypeScript error tag this variant corresponds to.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Write { .. } | Self::NoEvents { .. } | Self::ReceiptMissing { .. } => {
                "EventSinkWriteError"
            }
            Self::Append { .. } => "EventStoreAppendEventsError",
            Self::Projection(cause) => cause.tag(),
            Self::Sqlite(_) => "SqlError",
            Self::Event(_) => "SchemaError",
        }
    }

    /// The nested error's tag and message when this error wraps one.
    #[must_use]
    pub fn cause(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Write { cause, .. } => Some((cause.tag(), cause.to_string())),
            Self::Projection(inner) => match inner {
                ProjectionError::Sqlite(_) => None,
                _ => Some((inner.tag(), inner.to_string())),
            },
            _ => None,
        }
    }

    /// The command id the write error carries, when it has one.
    #[must_use]
    pub fn command_id(&self) -> Option<&str> {
        match self {
            Self::Write { command_id, .. } => command_id.as_deref(),
            _ => None,
        }
    }
}

fn wrap_write(
    error: EventSinkError,
    event_count: usize,
    command_id: Option<&str>,
) -> EventSinkError {
    match error {
        EventSinkError::Write { .. } => error,
        other => EventSinkError::Write {
            event_count: u64::try_from(event_count).unwrap_or(u64::MAX),
            command_id: command_id.map(str::to_owned),
            cause: Box::new(other),
        },
    }
}

/// Commits one command: its events, projections, receipt and effects in a single transaction.
pub fn commit_command(
    conn: &mut Connection,
    input: &CommitCommandInput,
    now: &str,
) -> Result<CommitOutcome, EventSinkError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match commit_command_in_tx(&tx, input, now) {
        Ok(outcome) => {
            tx.commit()?;
            Ok(outcome)
        }
        Err(error) => Err(wrap_write(
            error,
            input.events.len(),
            Some(&input.command_id),
        )),
    }
}

fn commit_command_in_tx(
    tx: &Transaction<'_>,
    input: &CommitCommandInput,
    now: &str,
) -> Result<CommitOutcome, EventSinkError> {
    let reserved_receipt = build_receipt(
        &input.command_id,
        &input.thread_id,
        &input.command_type,
        &input.accepted_at,
        0,
        "accepted",
        None,
    );
    let reserved = insert_receipt_if_absent(tx, &reserved_receipt)?;
    if !reserved {
        let receipt = read_receipt(tx, &input.command_id)?;
        let stored_events = read_events_by_command_id(tx, &input.command_id)?;
        return Ok(CommitOutcome {
            receipt,
            committed: false,
            stored_events,
        });
    }
    let events = parse_events(&input.events)?;
    let events = normalize(tx, &events)?;
    let stored_events = append_events(tx, &events, Some(&input.command_id))?;
    // A Stop that changes nothing can still queue the stop of its delegated tasks.
    let sequence = match stored_events.last() {
        Some(last) => last.sequence,
        None if input.effects.is_empty() => {
            return Err(EventSinkError::NoEvents {
                command_id: input.command_id.clone(),
            });
        }
        None => latest_thread_sequence(tx, &input.thread_id)?,
    };
    if !events.is_empty() {
        apply_all(tx, &events, sequence, now)?;
    }
    enqueue_effects(tx, &input.effects, now)?;
    let receipt = build_receipt(
        &input.command_id,
        &input.thread_id,
        &input.command_type,
        &input.accepted_at,
        sequence,
        "accepted",
        None,
    );
    upsert_receipt(tx, &receipt)?;
    Ok(CommitOutcome {
        receipt: receipt.clone(),
        committed: true,
        stored_events,
    })
}

fn build_receipt(
    command_id: &str,
    thread_id: &str,
    command_type: &str,
    accepted_at: &str,
    result_sequence: i64,
    status: &str,
    error: Option<&str>,
) -> CommandReceipt {
    CommandReceipt {
        command_id: command_id.to_owned(),
        thread_id: thread_id.to_owned(),
        command_type: command_type.to_owned(),
        accepted_at: accepted_at.to_owned(),
        result_sequence,
        status: status.to_owned(),
        error: error.map(str::to_owned),
    }
}

/// Stores a rejected command's receipt, returning the receipt already stored for its id.
pub fn commit_rejected_command(
    conn: &mut Connection,
    input: &RejectedCommandInput,
) -> Result<CommandReceipt, EventSinkError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| wrap_write(EventSinkError::Sqlite(error), 0, Some(&input.command_id)))?;
    let stored = match commit_rejected_command_in_tx(&tx, input) {
        Ok(stored) => stored,
        Err(error) => {
            return Err(wrap_write(error, 0, Some(&input.command_id)));
        }
    };
    tx.commit()
        .map_err(|error| wrap_write(EventSinkError::Sqlite(error), 0, Some(&input.command_id)))?;
    Ok(stored)
}

fn commit_rejected_command_in_tx(
    tx: &Transaction<'_>,
    input: &RejectedCommandInput,
) -> Result<CommandReceipt, EventSinkError> {
    let sequence = latest_thread_sequence(tx, &input.thread_id)?;
    let candidate = build_receipt(
        &input.command_id,
        &input.thread_id,
        &input.command_type,
        &input.rejected_at,
        sequence,
        "rejected",
        Some(&input.error),
    );
    if insert_receipt_if_absent(tx, &candidate)? {
        return Ok(candidate);
    }
    read_receipt(tx, &input.command_id)
}

/// Commits provider-side events with no receipt; the clock stamps the projection metadata.
pub fn write(
    conn: &mut Connection,
    events: &[Value],
    now: &str,
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match write_in_tx(&tx, events, now) {
        Ok(stored) => {
            tx.commit()?;
            Ok(stored)
        }
        Err(error) => Err(wrap_write(error, events.len(), None)),
    }
}

fn write_in_tx(
    tx: &Transaction<'_>,
    events: &[Value],
    now: &str,
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let events = parse_events(events)?;
    let events = normalize(tx, &events)?;
    let stored = append_events(tx, &events, None)?;
    if let Some(last) = stored.last() {
        apply_all(tx, &events, last.sequence, now)?;
    }
    Ok(stored)
}

fn parse_events(events: &[Value]) -> Result<Vec<DomainEvent>, EventSinkError> {
    let parsed = events
        .iter()
        .map(DomainEvent::parse)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(parsed
        .into_iter()
        .map(|mut event| {
            event.payload = projections::canonical_payload(&event.kind, &event.payload);
            event
        })
        .collect())
}

/// Allocates a position for each `turn-item.updated` payload before its event is appended.
fn normalize(
    tx: &Transaction<'_>,
    events: &[DomainEvent],
) -> Result<Vec<DomainEvent>, EventSinkError> {
    let mut run_ordinals: HashMap<&str, i64> = HashMap::new();
    for event in events {
        if matches!(event.kind.as_str(), "run.created" | "run.updated") {
            let run = event
                .payload
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(ordinal) = event.payload.get("ordinal").and_then(Value::as_i64) {
                run_ordinals.insert(run, ordinal);
            }
        }
    }
    let mut normalized = Vec::with_capacity(events.len());
    for event in events {
        if event.kind != "turn-item.updated" {
            normalized.push(event.clone());
            continue;
        }
        // `TurnItemPositionStore.normalize` reads the item's own run, not the event envelope's.
        let run_id = event.payload.get("runId").and_then(Value::as_str);
        let run_ordinal = run_id.and_then(|id| run_ordinals.get(id).copied());
        let keep_existing = event.payload.get("status").and_then(Value::as_str) == Some("pending");
        let ordinal = projections::allocate_turn_item_position(
            tx,
            &event.thread_id,
            event
                .payload
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            run_id,
            run_ordinal,
            keep_existing,
            false,
        )?;
        let mut next = event.clone();
        next.payload = projections::with_ordinal(&event.payload, ordinal);
        normalized.push(next);
    }
    Ok(normalized)
}

/// Appends each event to `orchestration_events`, one transaction row per event.
fn append_events(
    tx: &Transaction<'_>,
    events: &[DomainEvent],
    command_id: Option<&str>,
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let mut statement = tx.prepare(
        "INSERT INTO orchestration_events (
           event_id, aggregate_kind, stream_id, stream_version, event_type, occurred_at,
           command_id, causation_event_id, correlation_id, actor_kind, payload_json,
           metadata_json, application_event_version
         )
         VALUES (
           ?1, 'thread', ?2,
           COALESCE((
             SELECT MAX(stream_version) + 1 FROM orchestration_events
             WHERE aggregate_kind = 'thread' AND stream_id = ?2
           ), 0),
           ?3, ?4, ?5, NULL, ?5, 'server', ?6, ?7, 2
         )
         RETURNING sequence",
    )?;
    let mut stored = Vec::with_capacity(events.len());
    for event in events {
        let sequence = statement
            .query_row(
                rusqlite::params![
                    event.id,
                    event.thread_id,
                    event.kind,
                    event.occurred_at,
                    command_id,
                    event.payload.to_string(),
                    event.metadata().to_string(),
                ],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| EventSinkError::Append {
                event_count: events.len() as u64,
                cause: error,
            })?;
        stored.push(StoredEventRef {
            sequence,
            command_id: command_id.map(str::to_owned),
            event_id: event.id.clone(),
        });
    }
    Ok(stored)
}

fn apply_all(
    tx: &Transaction<'_>,
    events: &[DomainEvent],
    last_sequence: i64,
    now: &str,
) -> Result<(), EventSinkError> {
    for event in events {
        projections::apply(tx, event)?;
    }
    record_projected_sequence(tx, last_sequence, now)?;
    Ok(())
}

fn record_projected_sequence(
    tx: &Transaction<'_>,
    sequence: i64,
    now: &str,
) -> Result<(), EventSinkError> {
    tx.execute(
        "INSERT INTO orchestration_v2_projection_metadata (
           projection_name, schema_version, last_sequence, updated_at
         )
         VALUES ('thread-projections', ?1, ?2, ?3)
         ON CONFLICT(projection_name)
         DO UPDATE SET
           schema_version = excluded.schema_version,
           last_sequence = excluded.last_sequence,
           updated_at = excluded.updated_at",
        rusqlite::params![PROJECTION_SCHEMA_VERSION, sequence, now],
    )?;
    Ok(())
}

fn enqueue_effects(
    tx: &Transaction<'_>,
    effects: &[Value],
    now: &str,
) -> Result<(), EventSinkError> {
    for effect in effects {
        let effect_id = effect.get("id").and_then(Value::as_str);
        let command_id = effect.get("commandId").and_then(Value::as_str);
        let thread_id = effect.get("threadId").and_then(Value::as_str);
        let request = effect.get("request").filter(|request| request.is_object());
        let effect_type = request
            .and_then(|request| request.get("type"))
            .and_then(Value::as_str);
        // `PendingOrchestrationEffectV2.availableAt` is a top-level field, not part of `request`.
        let available_at = effect
            .get("availableAt")
            .and_then(Value::as_str)
            .unwrap_or(now);
        tx.execute(
            "INSERT INTO orchestration_v2_effect_outbox (
               effect_id, command_id, thread_id, effect_type, payload_json, status,
               attempt_count, available_at, created_at, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?7, ?7)
             ON CONFLICT(effect_id) DO NOTHING",
            rusqlite::params![
                effect_id,
                command_id,
                thread_id,
                effect_type,
                request.map_or_else(|| "{}".to_owned(), Value::to_string),
                available_at,
                now,
            ],
        )?;
    }
    Ok(())
}

fn insert_receipt_if_absent(
    tx: &Transaction<'_>,
    receipt: &CommandReceipt,
) -> Result<bool, EventSinkError> {
    let inserted = tx
        .prepare(
            "INSERT INTO orchestration_command_receipts (
               command_id, aggregate_kind, aggregate_id, command_type, accepted_at,
               result_sequence, status, error
             )
             VALUES (?1, 'thread', ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(command_id) DO NOTHING
             RETURNING command_id",
        )?
        .query_row(receipt_params(receipt), |row| row.get::<_, String>(0));
    match inserted {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(EventSinkError::Sqlite(error)),
    }
}

/// The receipt row's bindable parameters, in the column order both receipt writes use.
// reason: rusqlite binds tuples, and `serde_json::Value` is not a `ToSql` implementation.
fn receipt_params(receipt: &CommandReceipt) -> ReceiptParams<'_> {
    (
        receipt.command_id.as_str(),
        receipt.thread_id.as_str(),
        receipt.command_type.as_str(),
        receipt.accepted_at.as_str(),
        receipt.result_sequence,
        receipt.status.as_str(),
        receipt.error.as_deref(),
    )
}

type ReceiptParams<'a> = (
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    i64,
    &'a str,
    Option<&'a str>,
);

fn upsert_receipt(tx: &Transaction<'_>, receipt: &CommandReceipt) -> Result<(), EventSinkError> {
    tx.execute(
        "INSERT INTO orchestration_command_receipts (
           command_id, aggregate_kind, aggregate_id, command_type, accepted_at,
           result_sequence, status, error
         )
         VALUES (?1, 'thread', ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(command_id)
         DO UPDATE SET
           aggregate_kind = excluded.aggregate_kind,
           aggregate_id = excluded.aggregate_id,
           command_type = excluded.command_type,
           accepted_at = excluded.accepted_at,
           result_sequence = excluded.result_sequence,
           status = excluded.status,
           error = excluded.error",
        receipt_params(receipt),
    )?;
    Ok(())
}

fn read_receipt(tx: &Transaction<'_>, command_id: &str) -> Result<CommandReceipt, EventSinkError> {
    tx.prepare(
        "SELECT aggregate_id, command_type, accepted_at, result_sequence, status, error
         FROM orchestration_command_receipts
         WHERE command_id = ?1",
    )?
    .query_row(rusqlite::params![command_id], |row| {
        Ok(CommandReceipt {
            command_id: command_id.to_owned(),
            thread_id: row.get(0)?,
            command_type: row.get(1)?,
            accepted_at: row.get(2)?,
            result_sequence: row.get(3)?,
            status: row.get(4)?,
            error: row.get(5)?,
        })
    })
    .map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => EventSinkError::ReceiptMissing {
            command_id: command_id.to_owned(),
        },
        other => EventSinkError::Sqlite(other),
    })
}

fn read_events_by_command_id(
    tx: &Transaction<'_>,
    command_id: &str,
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let mut statement = tx.prepare(
        "SELECT sequence, event_id FROM orchestration_events
         WHERE command_id = ?1 ORDER BY sequence",
    )?;
    let rows = statement.query_map(rusqlite::params![command_id], |row| {
        Ok(StoredEventRef {
            sequence: row.get(0)?,
            command_id: Some(command_id.to_owned()),
            event_id: row.get(1)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, rusqlite::Error>>()
        .map_err(EventSinkError::Sqlite)
}

fn latest_thread_sequence(tx: &Transaction<'_>, thread_id: &str) -> Result<i64, EventSinkError> {
    Ok(tx.query_row(
        "SELECT COALESCE(MAX(sequence), 0)
         FROM orchestration_events INDEXED BY idx_orchestration_events_agent_stream_sequence
         WHERE application_event_version = 2 AND aggregate_kind = 'thread' AND stream_id = ?1",
        rusqlite::params![thread_id],
        |row| row.get::<_, i64>(0),
    )?)
}

#[cfg(test)]
mod tests {
    // reason: tests may panic on an unexpected SQLite or fixture failure.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use rusqlite::Connection;
    use serde_json::{Value, json};

    use super::{
        CommitCommandInput, EventSinkError, RejectedCommandInput, commit_command,
        commit_rejected_command,
    };

    const NOW: &str = "2026-01-01T00:00:00.000Z";

    fn database(dir: &std::path::Path) -> Connection {
        let target = dir.join("reference_statev2.sqlite");
        std::fs::copy(
            t3_parity_harness::golden_path("sqlite/reference_statev2.sqlite"),
            &target,
        )
        .unwrap();
        Connection::open(&target).unwrap()
    }

    fn thread_created(thread_id: &str) -> Value {
        let at = "2026-01-01T00:00:41.000Z";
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
                "runtimeMode": "full-access",
                "interactionMode": "default",
                "activeProviderThreadId": null,
                "archivedAt": null,
                "deletedAt": null,
                "lineage": {
                    "parentThreadId": null,
                    "relationshipToParent": null,
                    "rootThreadId": thread_id,
                },
                "createdAt": at,
                "updatedAt": at,
            }
        })
    }

    fn commit_input(
        command_id: &str,
        thread_id: &str,
        events: Vec<Value>,
        effects: Vec<Value>,
    ) -> CommitCommandInput {
        CommitCommandInput {
            command_id: command_id.to_owned(),
            thread_id: thread_id.to_owned(),
            command_type: "thread.create".to_owned(),
            accepted_at: NOW.to_owned(),
            events,
            effects,
        }
    }

    fn outbox_row(conn: &Connection, effect_id: &str) -> Value {
        conn.query_row(
            "SELECT available_at, created_at, payload_json FROM orchestration_v2_effect_outbox
             WHERE effect_id = ?1",
            rusqlite::params![effect_id],
            |row| {
                let available_at = row.get::<_, String>(0)?;
                let created_at = row.get::<_, String>(1)?;
                let payload = row.get::<_, String>(2)?;
                Ok(json!({
                    "availableAt": available_at,
                    "createdAt": created_at,
                    "payload": payload,
                }))
            },
        )
        .unwrap()
    }

    fn seeded(thread_id: &str) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(dir.path());
        let outcome = commit_command(
            &mut conn,
            &commit_input(
                "cmd:sink:create",
                thread_id,
                vec![thread_created(thread_id)],
                Vec::new(),
            ),
            NOW,
        )
        .unwrap();
        assert!(outcome.committed, "the seed thread commits");
        (dir, conn)
    }

    #[test]
    fn a_rejected_receipt_failure_wraps_as_a_write_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(dir.path());
        conn.execute_batch("DROP TABLE orchestration_command_receipts")
            .unwrap();
        let error = commit_rejected_command(
            &mut conn,
            &RejectedCommandInput {
                command_id: "cmd:sink:rejected".to_owned(),
                thread_id: "sink-rejected".to_owned(),
                command_type: "thread.archive".to_owned(),
                rejected_at: NOW.to_owned(),
                error: "Thread sink-rejected does not exist.".to_owned(),
            },
        )
        .unwrap_err();
        assert_eq!(error.tag(), "EventSinkWriteError");
        assert_eq!(error.command_id(), Some("cmd:sink:rejected"));
        assert!(
            matches!(&error, EventSinkError::Write { event_count: 0, .. }),
            "a rejected command wrote no events: {error}"
        );
    }

    #[test]
    fn a_command_with_only_an_effect_takes_the_threads_latest_sequence() {
        let (_dir, mut conn) = seeded("sink-effects");
        let outcome = commit_command(
            &mut conn,
            &commit_input(
                "cmd:sink:terminal",
                "sink-effects",
                Vec::new(),
                vec![json!({
                    "id": "effect:sink:terminal",
                    "commandId": "cmd:sink:terminal",
                    "threadId": "sink-effects",
                    "request": { "type": "terminal.cleanup" },
                })],
            ),
            NOW,
        )
        .unwrap();
        assert!(outcome.committed);
        assert_eq!(outcome.stored_events, Vec::<_>::new());
        assert_eq!(
            outcome.receipt.result_sequence, 1,
            "the thread's latest sequence"
        );
        assert_eq!(
            outbox_row(&conn, "effect:sink:terminal"),
            json!({
                "availableAt": NOW,
                "createdAt": NOW,
                "payload": r#"{"type":"terminal.cleanup"}"#,
            })
        );
    }

    #[test]
    fn an_effect_available_at_comes_from_the_effect_itself() {
        let (_dir, mut conn) = seeded("sink-available");
        commit_command(
            &mut conn,
            &commit_input(
                "cmd:sink:available",
                "sink-available",
                Vec::new(),
                vec![json!({
                    "id": "effect:sink:available",
                    "commandId": "cmd:sink:available",
                    "threadId": "sink-available",
                    "availableAt": "2030-01-01T00:00:00.000Z",
                    "request": { "type": "terminal.cleanup", "availableAt": "2024-01-01T00:00:00.000Z" },
                })],
            ),
            NOW,
        )
        .unwrap();
        assert_eq!(
            outbox_row(&conn, "effect:sink:available")["availableAt"],
            json!("2030-01-01T00:00:00.000Z")
        );
    }

    #[test]
    fn a_command_with_neither_events_nor_effects_fails() {
        let (_dir, mut conn) = seeded("sink-empty");
        let error = commit_command(
            &mut conn,
            &commit_input("cmd:sink:empty", "sink-empty", Vec::new(), Vec::new()),
            NOW,
        )
        .unwrap_err();
        assert_eq!(error.tag(), "EventSinkWriteError");
        assert_eq!(error.command_id(), Some("cmd:sink:empty"));
        assert_eq!(
            error.cause(),
            Some((
                "EventSinkWriteError",
                "Command cmd:sink:empty produced no orchestration events.".to_owned()
            ))
        );
    }
}
