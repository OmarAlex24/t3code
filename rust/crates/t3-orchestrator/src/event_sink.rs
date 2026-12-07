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
    let Some(last) = stored_events.last() else {
        return Err(EventSinkError::NoEvents {
            command_id: input.command_id.clone(),
        });
    };
    apply_all(tx, &events, last.sequence)?;
    enqueue_effects(tx, &input.effects, now)?;
    let receipt = build_receipt(
        &input.command_id,
        &input.thread_id,
        &input.command_type,
        &input.accepted_at,
        last.sequence,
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
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let sequence = latest_thread_sequence(&tx, &input.thread_id)?;
    let candidate = build_receipt(
        &input.command_id,
        &input.thread_id,
        &input.command_type,
        &input.rejected_at,
        sequence,
        "rejected",
        Some(&input.error),
    );
    let stored = if insert_receipt_if_absent(&tx, &candidate)? {
        candidate
    } else {
        read_receipt(&tx, &input.command_id)?
    };
    tx.commit()?;
    Ok(stored)
}

/// Commits provider-side events with no receipt; the clock stamps nothing here.
pub fn write(
    conn: &mut Connection,
    events: &[Value],
    _now: &str,
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match write_in_tx(&tx, events) {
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
) -> Result<Vec<StoredEventRef>, EventSinkError> {
    let events = parse_events(events)?;
    let events = normalize(tx, &events)?;
    let stored = append_events(tx, &events, None)?;
    if let Some(last) = stored.last() {
        apply_all(tx, &events, last.sequence)?;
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
        let run_id = event.run_id.as_deref();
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
) -> Result<(), EventSinkError> {
    for event in events {
        projections::apply(tx, event)?;
    }
    record_projected_sequence(tx, last_sequence)?;
    Ok(())
}

fn record_projected_sequence(tx: &Transaction<'_>, sequence: i64) -> Result<(), EventSinkError> {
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
        rusqlite::params![PROJECTION_SCHEMA_VERSION, sequence, utc_now()],
    )?;
    Ok(())
}

fn utc_now() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let seconds = i64::try_from(millis / 1000).unwrap_or_default();
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60,
        millis % 1000
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * shifted_month + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    })
    .unwrap_or(1);
    let year = if month < 3 { year + 1 } else { year };
    (year, month, day)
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
        let available_at = request
            .and_then(|request| request.get("availableAt"))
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
