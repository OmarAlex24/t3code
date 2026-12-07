//! The effect outbox and its worker: lease, execute, retry, dead-letter (lane F2-06).

use std::fmt::Write as _;
use std::future::Future;
use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use t3_contracts::DateTimeUtc;
use t3_sqlite::pool::SqlitePool;
use tokio::sync::Notify;

/// `SETTLED_EFFECT_RETENTION`: settled rows older than this many milliseconds are pruned.
const SETTLED_EFFECT_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// `PRUNE_BATCH_SIZE`: rows deleted per prune statement.
const PRUNE_BATCH_SIZE: usize = 500;
/// `layerWithOptions` default attempt budget.
const DEFAULT_MAX_ATTEMPTS: i64 = 5;
/// Retry backoff cap: `Math.min(30_000, ...)`.
const RETRY_DELAY_CAP_MS: i64 = 30_000;
/// Failure phrases that mean a `provider-turn.interrupt` found nothing left to interrupt.
const NON_RETRYABLE_INTERRUPT_PHRASES: [&str; 4] = [
    "is not active",
    "hard teardown is already in progress",
    "treating as already interrupted",
    "treating as already stopped",
];
/// The marker inside the error text when the starting run's state row is gone, so the failure
/// can never settle the run and must dead-letter instead of retrying forever.
const PROVIDER_TURN_START_STATE_MISSING: &str = "ProviderTurnStartRunStateMissingError";

/// Outbox and worker failures: SQLite errors, bad timestamps, undecodable payloads, lost leases.
#[derive(Debug, thiserror::Error)]
pub enum EffectOutboxError {
    /// A statement failed inside SQLite.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// The pool's writer failed outside the statement.
    #[error(transparent)]
    Pool(#[from] t3_sqlite::SqliteError),
    /// A stored timestamp the TS clock would reject.
    #[error("Invalid available_at timestamp: {0}")]
    InvalidTimestamp(String),
    /// The row's `payload_json` is not a JSON object with a string `type`.
    #[error("the effect payload cannot be decoded")]
    UndecodablePayload,
    /// The pending request is not a JSON object with a string `type`.
    #[error("the effect request is not a JSON object with a string \"type\"")]
    InvalidRequest,
    /// The worker no longer owns the effect lease.
    #[error("the worker no longer owns the effect lease")]
    LeaseLost,
}

/// The worker loop's error surface; the outbox functions share it.
pub type WorkerError = EffectOutboxError;

/// One `orchestration_v2_effect_outbox` row with its payload decoded (`rowToEffect`).
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxEffect {
    /// Row `effect_id`.
    pub id: String,
    /// Row `command_id`.
    pub command_id: String,
    /// Row `thread_id`.
    pub thread_id: String,
    /// The decoded `payload_json`, the TS `OrchestrationEffectRequestV2`.
    pub request: Value,
    /// Row `status`.
    pub status: String,
    /// Row `attempt_count`.
    pub attempt_count: i64,
    /// Row `available_at`.
    pub available_at: String,
    /// Row `lease_owner`.
    pub lease_owner: Option<String>,
    /// Row `lease_expires_at`.
    pub lease_expires_at: Option<String>,
    /// Row `created_at`.
    pub created_at: String,
    /// Row `updated_at`.
    pub updated_at: String,
    /// Row `completed_at`.
    pub completed_at: Option<String>,
    /// Row `last_error`.
    pub last_error: Option<String>,
}

impl OutboxEffect {
    /// The TS `OrchestrationEffectV2` wire object, in TS key order.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_owned(), json!(self.id));
        map.insert("commandId".to_owned(), json!(self.command_id));
        map.insert("threadId".to_owned(), json!(self.thread_id));
        map.insert("request".to_owned(), self.request.clone());
        map.insert("status".to_owned(), json!(self.status));
        map.insert("attemptCount".to_owned(), json!(self.attempt_count));
        map.insert("availableAt".to_owned(), json!(self.available_at));
        map.insert(
            "leaseOwner".to_owned(),
            optional(self.lease_owner.as_deref()),
        );
        map.insert("createdAt".to_owned(), json!(self.created_at));
        map.insert("updatedAt".to_owned(), json!(self.updated_at));
        map.insert(
            "completedAt".to_owned(),
            optional(self.completed_at.as_deref()),
        );
        map.insert("lastError".to_owned(), optional(self.last_error.as_deref()));
        Value::Object(map)
    }
}

fn optional(value: Option<&str>) -> Value {
    match value {
        Some(value) => json!(value),
        None => Value::Null,
    }
}

/// A `PendingOrchestrationEffectV2` awaiting `enqueue`.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingEffect {
    /// The effect id.
    pub id: String,
    /// The command that produced the effect.
    pub command_id: String,
    /// The thread the effect acts on.
    pub thread_id: String,
    /// The effect request object; its `type` becomes `effect_type`.
    pub request: Value,
    /// When the effect becomes claimable; `None` means "now".
    pub available_at: Option<String>,
}

/// `claimNext` inputs (`workerId`, `excludeRestartContinuations`, `maxRunningTitleGenerations`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimOptions {
    /// The leasing worker's id.
    pub worker_id: String,
    /// Skip live `provider-runtime.continue` rows.
    pub exclude_restart_continuations: bool,
    /// Cap on concurrently running `thread-title.generate` rows.
    pub max_running_title_generations: Option<i64>,
}

/// `nextClaimableAt` inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NextClaimableOptions {
    /// Cap on concurrently running `thread-title.generate` rows.
    pub max_running_title_generations: Option<i64>,
}

/// The outbox columns `rowToEffect` reads, in `EffectRow` order.
const ROW_COLUMNS: &str = "effect_id, command_id, thread_id, effect_type, payload_json, status, \
    attempt_count, available_at, lease_owner, lease_expires_at, created_at, updated_at, \
    completed_at, last_error";

/// A row before the payload decode; decoding can fail, so it happens outside the row mapper.
struct RawRow {
    effect_id: String,
    effect_type: String,
    payload_json: String,
    status: String,
    attempt_count: i64,
    available_at: String,
    lease_owner: Option<String>,
    lease_expires_at: Option<String>,
    created_at: String,
    updated_at: String,
    completed_at: Option<String>,
    last_error: Option<String>,
    command_id: String,
    thread_id: String,
}

impl RawRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            effect_id: row.get(0)?,
            command_id: row.get(1)?,
            thread_id: row.get(2)?,
            effect_type: row.get(3)?,
            payload_json: row.get(4)?,
            status: row.get(5)?,
            attempt_count: row.get(6)?,
            available_at: row.get(7)?,
            lease_owner: row.get(8)?,
            lease_expires_at: row.get(9)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
            completed_at: row.get(12)?,
            last_error: row.get(13)?,
        })
    }
}

/// Decodes one raw row; fails when `payload_json` is not a JSON object with a string `type`.
fn build_effect(row: RawRow) -> Result<OutboxEffect, EffectOutboxError> {
    let request: Value = serde_json::from_str(&row.payload_json)
        .map_err(|_| EffectOutboxError::UndecodablePayload)?;
    if !request.is_object() || request.get("type").and_then(Value::as_str).is_none() {
        return Err(EffectOutboxError::UndecodablePayload);
    }
    Ok(OutboxEffect {
        id: row.effect_id,
        command_id: row.command_id,
        thread_id: row.thread_id,
        request,
        status: row.status,
        attempt_count: row.attempt_count,
        available_at: row.available_at,
        lease_owner: row.lease_owner,
        lease_expires_at: row.lease_expires_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
        completed_at: row.completed_at,
        last_error: row.last_error,
    })
}

/// `claimableCandidatePredicate`; the placeholders are the statement's own `?n` tokens.
fn claimable_predicate(
    available_placeholder: Option<&str>,
    exclude_restart_continuations: bool,
    title_placeholder: Option<&str>,
) -> String {
    let available = match available_placeholder {
        Some(placeholder) => format!("candidate.available_at <= {placeholder}"),
        None => "1 = 1".to_owned(),
    };
    let active_type = if exclude_restart_continuations {
        "active.effect_type != 'provider-runtime.continue'"
    } else {
        "1 = 1"
    };
    let title = match title_placeholder {
        Some(placeholder) => format!(
            "(candidate.effect_type != 'thread-title.generate' OR (SELECT COUNT(*) FROM orchestration_v2_effect_outbox AS running_title WHERE running_title.status = 'running' AND running_title.effect_type = 'thread-title.generate') < {placeholder})"
        ),
        None => "1 = 1".to_owned(),
    };
    format!(
        "{available}
        AND candidate.status = 'pending'
        AND NOT EXISTS (
          SELECT 1
          FROM orchestration_v2_effect_outbox AS active
          WHERE active.thread_id = candidate.thread_id
            AND (
              active.status = 'running'
              OR (
                active.status = 'pending'
                AND active.rowid < candidate.rowid
                AND {active_type}
              )
            )
            AND (
              (
                candidate.effect_type = 'thread-title.generate'
                AND active.effect_type = 'thread-title.generate'
              )
              OR
              (
                candidate.effect_type != 'thread-title.generate'
                AND active.effect_type != 'thread-title.generate'
              )
            )
            -- A conversation-only rewind touches no files, and a capture that commits after it
            -- finds its run rolled back and discards itself.
            AND NOT (
              candidate.effect_type = 'provider-thread.rollback'
              AND COALESCE(json_extract(candidate.payload_json, '$.restoreFiles'), 1) = 0
              AND active.effect_type = 'checkpoint.capture'
            )
            -- A provider can hold a steer for minutes (Cursor while subagents run); Stop must
            -- not wait for it. A steer the interrupt overtakes is requeued as unread.
            AND NOT (
              candidate.effect_type = 'provider-turn.interrupt'
              AND active.effect_type = 'provider-turn.steer'
            )
        )
        AND {title}"
    )
}

/// Inserts rows only; `ON CONFLICT(effect_id) DO NOTHING`, like the TS `enqueue`.
pub fn enqueue(
    conn: &Connection,
    now: &str,
    effects: &[PendingEffect],
) -> Result<(), EffectOutboxError> {
    for effect in effects {
        let effect_type = effect
            .request
            .get("type")
            .and_then(Value::as_str)
            .ok_or(EffectOutboxError::InvalidRequest)?;
        let payload_json = serde_json::to_string(&effect.request)
            .map_err(|_| EffectOutboxError::InvalidRequest)?;
        let available_at = effect.available_at.as_deref().unwrap_or(now);
        conn.execute(
            "INSERT INTO orchestration_v2_effect_outbox (
                effect_id,
                command_id,
                thread_id,
                effect_type,
                payload_json,
                status,
                attempt_count,
                available_at,
                created_at,
                updated_at
              )
              VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?7, ?7)
              ON CONFLICT(effect_id) DO NOTHING",
            rusqlite::params![
                effect.id,
                effect.command_id,
                effect.thread_id,
                effect_type,
                payload_json,
                available_at,
                now
            ],
        )?;
    }
    Ok(())
}

/// `get`: one row by id, decoded; `None` when the row does not exist.
pub fn get(conn: &Connection, effect_id: &str) -> Result<Option<OutboxEffect>, EffectOutboxError> {
    let sql = format!(
        "SELECT {ROW_COLUMNS} FROM orchestration_v2_effect_outbox WHERE effect_id = ?1 LIMIT 1"
    );
    let rows = conn
        .prepare(&sql)?
        .query_map(rusqlite::params![effect_id], RawRow::from_row)?
        .collect::<rusqlite::Result<Vec<RawRow>>>()?;
    rows.into_iter().next().map(build_effect).transpose()
}

/// `listByCommandId`: rows for one command ordered by `created_at`, then `effect_id`.
pub fn list_by_command_id(
    conn: &Connection,
    command_id: &str,
) -> Result<Vec<OutboxEffect>, EffectOutboxError> {
    let sql = format!(
        "SELECT {ROW_COLUMNS} FROM orchestration_v2_effect_outbox
         WHERE command_id = ?1
         ORDER BY created_at ASC, effect_id ASC"
    );
    let rows = conn
        .prepare(&sql)?
        .query_map(rusqlite::params![command_id], RawRow::from_row)?
        .collect::<rusqlite::Result<Vec<RawRow>>>()?;
    rows.into_iter().map(build_effect).collect()
}

/// `cancelUnsettled`: cancels unsettled rows of one thread and returns their ids.
pub fn cancel_unsettled(
    conn: &Connection,
    now: &str,
    thread_id: &str,
    effect_types: &[&str],
    reason: &str,
) -> Result<Vec<String>, EffectOutboxError> {
    if effect_types.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'cancelled',
           lease_owner = NULL,
           completed_at = ?1,
           updated_at = ?1,
           last_error = ?2
         WHERE thread_id = ?3
           AND status IN ('pending', 'running')
           AND effect_type IN (",
    );
    for index in 0..effect_types.len() {
        if index > 0 {
            sql.push_str(", ");
        }
        let _ = write!(sql, "?{}", index + 4);
    }
    sql.push_str(") RETURNING effect_id");
    let mut params: Vec<rusqlite::types::Value> = vec![
        rusqlite::types::Value::Text(now.to_owned()),
        rusqlite::types::Value::Text(reason.to_owned()),
        rusqlite::types::Value::Text(thread_id.to_owned()),
    ];
    params.extend(
        effect_types
            .iter()
            .map(|t| rusqlite::types::Value::Text((*t).to_owned())),
    );
    conn.prepare(&sql)?
        .query_map(rusqlite::params_from_iter(params), |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(EffectOutboxError::Sqlite)
}

/// `claimNext`: leases the next claimable row, failing undecodable rows and claiming on.
pub fn claim_next(
    conn: &Connection,
    now: &str,
    options: &ClaimOptions,
) -> Result<Option<OutboxEffect>, EffectOutboxError> {
    let predicate = claimable_predicate(
        Some("?3"),
        options.exclude_restart_continuations,
        options.max_running_title_generations.as_ref().map(|_| "?4"),
    );
    let excluded = if options.exclude_restart_continuations {
        "AND candidate.effect_type != 'provider-runtime.continue'"
    } else {
        "AND 1 = 1"
    };
    let sql = format!(
        "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'running',
           attempt_count = attempt_count + 1,
           lease_owner = ?1,
           updated_at = ?2,
           last_error = NULL
         WHERE effect_id = (
           SELECT candidate.effect_id
           FROM orchestration_v2_effect_outbox AS candidate
           WHERE {predicate}
             {excluded}
           ORDER BY candidate.available_at ASC, candidate.created_at ASC, candidate.effect_id ASC
           LIMIT 1
         )
         RETURNING {ROW_COLUMNS}"
    );
    loop {
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![&options.worker_id, &now, &now];
        params.extend(
            options
                .max_running_title_generations
                .as_ref()
                .map(|count| count as &dyn rusqlite::ToSql),
        );
        let row = conn
            .prepare(&sql)?
            .query_map(rusqlite::params_from_iter(params), RawRow::from_row)?
            .next()
            .transpose()?;
        let Some(row) = row else {
            return Ok(None);
        };
        let effect_id = row.effect_id.clone();
        let effect_type = row.effect_type.clone();
        if let Ok(effect) = build_effect(row) {
            return Ok(Some(effect));
        }
        // Left running, an unreadable row would block every later effect on its thread.
        let error = format!("This server build cannot decode the {effect_type} effect.");
        fail(conn, now, &effect_id, &options.worker_id, &error)?;
    }
}

/// `nextClaimableAt`: the earliest `available_at` of a claimable row, or `None`.
pub fn next_claimable_at(
    conn: &Connection,
    options: &NextClaimableOptions,
) -> Result<Option<String>, EffectOutboxError> {
    let predicate = claimable_predicate(
        None,
        false,
        options.max_running_title_generations.as_ref().map(|_| "?1"),
    );
    let sql = format!(
        "SELECT MIN(candidate.available_at) AS available_at
         FROM orchestration_v2_effect_outbox AS candidate
         WHERE {predicate}"
    );
    let mut params: Vec<&dyn rusqlite::ToSql> = Vec::new();
    params.extend(
        options
            .max_running_title_generations
            .as_ref()
            .map(|count| count as &dyn rusqlite::ToSql),
    );
    let available: Option<String> = conn
        .prepare(&sql)?
        .query_row(rusqlite::params_from_iter(params), |row| row.get(0))?;
    if let Some(value) = &available {
        DateTimeUtc::parse(value)
            .map_err(|_| EffectOutboxError::InvalidTimestamp(value.clone()))?;
    }
    Ok(available)
}

/// `succeed`: settles a running row this worker leases; `false` when the lease is gone.
pub fn succeed(
    conn: &Connection,
    now: &str,
    effect_id: &str,
    worker_id: &str,
) -> Result<bool, EffectOutboxError> {
    let changed = conn
        .prepare(
            "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'succeeded',
           lease_owner = NULL,
           completed_at = ?1,
           updated_at = ?1,
           last_error = NULL
         WHERE effect_id = ?2
           AND status = 'running'
           AND lease_owner = ?3
         RETURNING effect_id",
        )?
        .query_map(rusqlite::params![now, effect_id, worker_id], |row| {
            row.get::<_, String>(0)
        })?
        .count();
    Ok(changed == 1)
}

/// `retry`: requeues a running row for `max(0, delay_ms)` milliseconds from now.
pub fn retry(
    conn: &Connection,
    now: &str,
    effect_id: &str,
    worker_id: &str,
    error: &str,
    delay_ms: i64,
) -> Result<bool, EffectOutboxError> {
    let now =
        DateTimeUtc::parse(now).map_err(|_| EffectOutboxError::InvalidTimestamp(now.to_owned()))?;
    let available_at = DateTimeUtc::from_epoch_millis(now.epoch_millis() + delay_ms.max(0))
        .map_err(|_| EffectOutboxError::InvalidTimestamp(now.to_iso_string()))?
        .to_iso_string();
    let changed = conn
        .prepare(
            "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'pending',
           available_at = ?1,
           lease_owner = NULL,
           updated_at = ?2,
           last_error = ?3
         WHERE effect_id = ?4
           AND status = 'running'
           AND lease_owner = ?5
         RETURNING effect_id",
        )?
        .query_map(
            rusqlite::params![
                available_at,
                now.to_iso_string(),
                error,
                effect_id,
                worker_id
            ],
            |row| row.get::<_, String>(0),
        )?
        .count();
    Ok(changed == 1)
}

/// `fail`: dead-letters a running row this worker leases.
pub fn fail(
    conn: &Connection,
    now: &str,
    effect_id: &str,
    worker_id: &str,
    error: &str,
) -> Result<bool, EffectOutboxError> {
    let changed = conn
        .prepare(
            "UPDATE orchestration_v2_effect_outbox
         SET
           status = 'failed',
           lease_owner = NULL,
           completed_at = ?1,
           updated_at = ?1,
           last_error = ?2
         WHERE effect_id = ?3
           AND status = 'running'
           AND lease_owner = ?4
         RETURNING effect_id",
        )?
        .query_map(rusqlite::params![now, error, effect_id, worker_id], |row| {
            row.get::<_, String>(0)
        })?
        .count();
    Ok(changed == 1)
}

/// `pruneSettled`: deletes settled rows older than the retention, in batches.
pub fn prune_settled(conn: &Connection, now: &str) -> Result<i64, EffectOutboxError> {
    let now =
        DateTimeUtc::parse(now).map_err(|_| EffectOutboxError::InvalidTimestamp(now.to_owned()))?;
    let cutoff = DateTimeUtc::from_epoch_millis(
        now.epoch_millis().max(SETTLED_EFFECT_RETENTION_MS) - SETTLED_EFFECT_RETENTION_MS,
    )
    .map_err(|_| EffectOutboxError::InvalidTimestamp(now.to_iso_string()))?
    .to_iso_string();
    // Live continuations retain their preceding intent's cumulative crash budget.
    let delete_batch = "DELETE FROM orchestration_v2_effect_outbox
         WHERE rowid IN (
           SELECT rowid
           FROM orchestration_v2_effect_outbox
           WHERE status IN ('succeeded', 'cancelled')
             AND completed_at < ?1
             AND NOT (
               effect_type = 'provider-runtime.continue'
               AND EXISTS (
                 SELECT 1 FROM orchestration_v2_projection_runs AS recovery_run
                 WHERE recovery_run.thread_id = orchestration_v2_effect_outbox.thread_id
                   AND recovery_run.status IN ('queued', 'preparing', 'starting', 'running', 'waiting')
                   AND json_extract(recovery_run.payload_json, '$.restartContinuationOfRunId') =
                     json_extract(orchestration_v2_effect_outbox.payload_json, '$.sourceRunId')
               )
             )
           LIMIT 500
         )
         RETURNING effect_id";
    let mut pruned = 0_i64;
    loop {
        let deleted = conn
            .prepare(delete_batch)?
            .query_map(rusqlite::params![&cutoff], |row| row.get::<_, String>(0))?
            .count();
        pruned += i64::try_from(deleted).unwrap_or(i64::MAX);
        if deleted < PRUNE_BATCH_SIZE {
            return Ok(pruned);
        }
    }
}

/// The worker retry backoff: `Math.min(30_000, 100 * 2 ** Math.max(0, attemptCount - 1))`.
#[must_use]
pub fn retry_delay_ms(attempt_count: i64) -> i64 {
    let before = if attempt_count <= 1 {
        0
    } else {
        attempt_count - 1
    };
    let exponent = u32::try_from(before).unwrap_or(63);
    let mut delay = 100_i64;
    for _ in 0..exponent {
        delay = match delay.checked_mul(2) {
            Some(next) => next,
            None => return RETRY_DELAY_CAP_MS,
        };
    }
    delay.min(RETRY_DELAY_CAP_MS)
}

/// Runs one claimed effect; the `Err` text is the TS `Cause.pretty` the row stores.
pub trait EffectExecutor: Send + Sync {
    /// Executes `effect`; `will_retry` is true when another attempt may follow.
    fn execute(
        &self,
        effect: &OutboxEffect,
        will_retry: bool,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

/// The `EffectWorker` loop: claim, execute, succeed / retry / fail.
pub struct EffectWorker<E: EffectExecutor> {
    pool: Arc<SqlitePool>,
    executor: E,
    worker_id: String,
    max_attempts: i64,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
    notify: Arc<Notify>,
}

impl<E: EffectExecutor> EffectWorker<E> {
    /// Builds a worker; `max_attempts` defaults to 5 and is clamped to at least 1.
    #[must_use]
    pub fn new(
        pool: Arc<SqlitePool>,
        executor: E,
        worker_id: String,
        max_attempts: Option<i64>,
        clock: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            pool,
            executor,
            worker_id,
            max_attempts: max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS).max(1),
            clock,
            notify: Arc::new(Notify::new()),
        }
    }

    /// Wakes one task waiting in `await_work` (the TS `notifyAvailable`).
    pub fn notify_available(&self) {
        self.notify.notify_one();
    }

    /// Resolves when work is notified (the TS `awaitAvailable`).
    pub async fn await_work(&self) {
        self.notify.notified().await;
    }

    /// Claims one effect, executes it, and settles it; `false` when nothing was claimable.
    pub async fn run_once(&self) -> Result<bool, WorkerError> {
        let now = (self.clock)();
        let options = ClaimOptions {
            worker_id: self.worker_id.clone(),
            exclude_restart_continuations: false,
            max_running_title_generations: None,
        };
        let claimed = self
            .run_outbox(move |conn| claim_next(conn, &now, &options))
            .await?;
        let Some(effect) = claimed else {
            return Ok(false);
        };
        let will_retry = effect.attempt_count < self.max_attempts;
        let outcome = self.executor.execute(&effect, will_retry).await;
        let now = (self.clock)();
        let worker_id = self.worker_id.clone();
        let effect_id = effect.id.clone();
        let settled = match outcome {
            Ok(()) => {
                self.run_outbox(move |conn| succeed(conn, &now, &effect_id, &worker_id))
                    .await?
            }
            Err(error) => {
                let effect_type = effect
                    .request
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let error_lower = error.to_ascii_lowercase();
                let non_retryable = effect_type == "provider-turn.interrupt"
                    && NON_RETRYABLE_INTERRUPT_PHRASES
                        .iter()
                        .any(|phrase| error_lower.contains(phrase));
                // A starting run keeps its owner: retrying may still clean it up, dead-lettering
                // would strand the run (the TS `ownsStartingRun` / `cannotSettleRun` pair).
                let owns_starting_run =
                    matches!(effect_type, "provider-turn.start" | "provider-turn.restart")
                        || (effect_type == "provider-session.detach"
                            && effect
                                .request
                                .get("handoffRunId")
                                .is_some_and(|value| !value.is_null()));
                let cannot_settle_run = error.contains(PROVIDER_TURN_START_STATE_MISSING);
                if non_retryable {
                    self.run_outbox(move |conn| succeed(conn, &now, &effect_id, &worker_id))
                        .await?
                } else if effect.attempt_count >= self.max_attempts
                    && (!owns_starting_run || cannot_settle_run)
                {
                    self.run_outbox(move |conn| fail(conn, &now, &effect_id, &worker_id, &error))
                        .await?
                } else {
                    let delay_ms = retry_delay_ms(effect.attempt_count);
                    self.run_outbox(move |conn| {
                        retry(conn, &now, &effect_id, &worker_id, &error, delay_ms)
                    })
                    .await?
                }
            }
        };
        if !settled {
            return Err(EffectOutboxError::LeaseLost);
        }
        self.notify.notify_one();
        Ok(true)
    }

    /// Runs `run_once` until it finds no work or `max_effects` effects settled.
    pub async fn drain(&self, max_effects: usize) -> Result<usize, WorkerError> {
        let mut completed = 0;
        while completed < max_effects && self.run_once().await? {
            completed += 1;
        }
        Ok(completed)
    }

    /// Runs one outbox job on the pool's writer, carrying its error back to the caller.
    async fn run_outbox<T>(
        &self,
        job: impl FnOnce(&mut Connection) -> Result<T, WorkerError> + Send + 'static,
    ) -> Result<T, WorkerError>
    where
        T: Send + 'static,
    {
        let (value, failure) = self
            .pool
            .write(move |conn| {
                Ok(match job(conn) {
                    Ok(value) => (Some(value), None),
                    Err(error) => (None, Some(error)),
                })
            })
            .await?;
        if let Some(error) = failure {
            return Err(error);
        }
        // The job reports None exactly when it errs, so the fallback cannot fire.
        value.ok_or(EffectOutboxError::LeaseLost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::Ordering::SeqCst;

    /// The test clock's fixed instant, in epoch millis.
    const TEST_EPOCH_START: i64 = 1_767_225_600_000;

    struct FailingExecutor(String);

    impl EffectExecutor for FailingExecutor {
        // reason: the trait pins `impl Future`, so `async fn` cannot match it.
        #[allow(clippy::manual_async_fn)]
        fn execute(
            &self,
            _effect: &OutboxEffect,
            _will_retry: bool,
        ) -> impl std::future::Future<Output = Result<(), String>> + Send {
            async move { Err(self.0.clone()) }
        }
    }

    fn clock() -> Arc<dyn Fn() -> String + Send + Sync> {
        let epoch = Arc::new(AtomicI64::new(TEST_EPOCH_START));
        Arc::new(move || {
            let millis = epoch.load(SeqCst);
            DateTimeUtc::from_epoch_millis(millis)
                .expect("the test clock stays inside the Date range")
                .to_iso_string()
        })
    }

    async fn row_state(pool: &SqlitePool) -> (String, i64, Option<String>) {
        pool.write(|conn| {
            Ok(conn.query_row(
                "SELECT status, attempt_count, last_error FROM orchestration_v2_effect_outbox
                 WHERE effect_id = 'effect-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .await
        .expect("query the row")
    }

    /// Runs one `max_attempts = 1` worker against a failing executor and returns the settled row.
    async fn settle_one(request_type: &str, error: &str) -> (String, i64, Option<String>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let pool = Arc::new(SqlitePool::open(dir.path().join("state.sqlite"), 1).expect("pool"));
        pool.write(t3_sqlite::migrations::run_all)
            .await
            .expect("migrations");
        let worker = EffectWorker::new(
            Arc::clone(&pool),
            FailingExecutor(error.to_owned()),
            "worker-test".to_owned(),
            Some(1),
            clock(),
        );
        let effect = PendingEffect {
            id: "effect-1".to_owned(),
            command_id: "cmd:effect-1".to_owned(),
            thread_id: "thread-a".to_owned(),
            request: json!({ "type": request_type }),
            available_at: None,
        };
        let now = DateTimeUtc::from_epoch_millis(TEST_EPOCH_START)
            .expect("epoch")
            .to_iso_string();
        pool.write(move |conn| {
            enqueue(conn, &now, &[effect]).expect("the valid effect request enqueues");
            Ok(())
        })
        .await
        .expect("enqueue");
        assert!(
            worker
                .run_once()
                .await
                .expect("run_once settled the effect"),
            "case {request_type}: the effect settled"
        );
        row_state(&pool).await
    }

    #[tokio::test]
    async fn start_failure_keeps_retrying_even_at_max_attempts() {
        let row = settle_one("provider-turn.start", "boom").await;
        assert_eq!(
            row,
            ("pending".to_owned(), 1, Some("boom".to_owned())),
            "case provider-turn.start boom"
        );
    }

    #[tokio::test]
    async fn start_failure_cannot_settle_run_dead_letters() {
        let row = settle_one(
            "provider-turn.start",
            "execution failed: ProviderTurnStartRunStateMissingError: run is gone",
        )
        .await;
        assert_eq!(
            row,
            (
                "failed".to_owned(),
                1,
                Some(
                    "execution failed: ProviderTurnStartRunStateMissingError: run is gone"
                        .to_owned()
                )
            ),
            "case provider-turn.start state missing"
        );
    }

    #[tokio::test]
    async fn interrupt_failure_that_is_not_active_succeeds() {
        let row = settle_one("provider-turn.interrupt", "Provider turn is not active").await;
        assert_eq!(
            row,
            ("succeeded".to_owned(), 1, None),
            "case provider-turn.interrupt not active"
        );
    }

    #[tokio::test]
    async fn restart_failure_is_not_treated_as_non_retryable() {
        let row = settle_one("provider-turn.restart", "is not active").await;
        assert_eq!(
            row,
            ("pending".to_owned(), 1, Some("is not active".to_owned())),
            "case provider-turn.restart is not active"
        );
    }

    #[tokio::test]
    async fn plain_effect_failure_dead_letters_at_max_attempts() {
        let row = settle_one("terminal.cleanup", "boom").await;
        assert_eq!(
            row,
            ("failed".to_owned(), 1, Some("boom".to_owned())),
            "case terminal.cleanup boom"
        );
    }

    #[test]
    fn retry_delay_matches_the_ts_backoff() {
        assert_eq!(retry_delay_ms(0), 100);
        assert_eq!(retry_delay_ms(1), 100);
        assert_eq!(retry_delay_ms(2), 200);
        assert_eq!(retry_delay_ms(3), 400);
        assert_eq!(retry_delay_ms(4), 800);
        assert_eq!(retry_delay_ms(5), 1_600);
        assert_eq!(retry_delay_ms(20), RETRY_DELAY_CAP_MS);
        assert_eq!(retry_delay_ms(i64::MAX), RETRY_DELAY_CAP_MS);
    }

    #[test]
    fn to_json_uses_the_ts_key_order() {
        let effect = OutboxEffect {
            id: "effect-01".to_owned(),
            command_id: "cmd:effect-01".to_owned(),
            thread_id: "thread-a".to_owned(),
            request: json!({ "type": "terminal.cleanup" }),
            status: "running".to_owned(),
            attempt_count: 1,
            available_at: "2026-01-01T00:00:00.000Z".to_owned(),
            lease_owner: Some("worker-1".to_owned()),
            lease_expires_at: None,
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            completed_at: None,
            last_error: None,
        };
        let value = effect.to_json();
        let keys: Vec<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "commandId",
                "threadId",
                "request",
                "status",
                "attemptCount",
                "availableAt",
                "leaseOwner",
                "createdAt",
                "updatedAt",
                "completedAt",
                "lastError",
            ]
        );
        assert_eq!(value["leaseOwner"], json!("worker-1"));
        assert_eq!(value["completedAt"], Value::Null);
    }
}
