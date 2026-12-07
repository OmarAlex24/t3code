// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering::SeqCst;

use rusqlite::Connection;
use serde_json::Value;
use serde_json::json;
use t3_contracts::DateTimeUtc;
use t3_orchestrator::effect_worker;
use t3_orchestrator::effect_worker::ClaimOptions;
use t3_orchestrator::effect_worker::EffectExecutor;
use t3_orchestrator::effect_worker::EffectOutboxError;
use t3_orchestrator::effect_worker::EffectWorker;
use t3_orchestrator::effect_worker::NextClaimableOptions;
use t3_orchestrator::effect_worker::OutboxEffect;
use t3_orchestrator::effect_worker::PendingEffect;
use t3_orchestrator::recovery;
use t3_sqlite::pool::SqlitePool;

/// The fixture's clock instant; every step stamps its operations with it.
const EPOCH_START: &str = "2026-01-01T00:00:00.000Z";

fn fresh_database() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    t3_sqlite::migrations::run_all(&mut conn).unwrap();
    conn
}

fn table_rows(conn: &Connection) -> Vec<Value> {
    let mut statement = conn
        .prepare("SELECT * FROM orchestration_v2_effect_outbox ORDER BY effect_id")
        .unwrap();
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    statement
        .query_map([], |row| {
            let mut object = serde_json::Map::new();
            for (index, name) in columns.iter().enumerate() {
                let value = match row.get_ref(index).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(value) => json!(value),
                    rusqlite::types::ValueRef::Real(value) => json!(value),
                    rusqlite::types::ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                    rusqlite::types::ValueRef::Blob(blob) => json!(blob.to_vec()),
                };
                object.insert(name.clone(), value);
            }
            Ok(Value::Object(object))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn pending_effect(value: &Value) -> PendingEffect {
    PendingEffect {
        id: value["id"].as_str().unwrap().to_owned(),
        command_id: value["commandId"].as_str().unwrap().to_owned(),
        thread_id: value["threadId"].as_str().unwrap().to_owned(),
        request: value["request"].clone(),
        available_at: value
            .get("availableAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

fn max_running_title_generations(input: &Value) -> Option<i64> {
    input
        .get("maxRunningTitleGenerations")
        .and_then(Value::as_i64)
}

fn run_enqueue(conn: &Connection, at: &str, input: &Value) -> Value {
    let effects: Vec<PendingEffect> = input
        .as_array()
        .unwrap_or_else(|| panic!("enqueue input must be an array"))
        .iter()
        .map(pending_effect)
        .collect();
    effect_worker::enqueue(conn, at, &effects).unwrap_or_else(|error| panic!("enqueue: {error}"));
    json!(null)
}

fn run_insert_raw(conn: &Connection, at: &str, input: &Value) -> Value {
    // The fixture rows derive `command_id` as `cmd:<effectId>`.
    let effect_id = input["effectId"].as_str().unwrap();
    conn.execute(
        "INSERT INTO orchestration_v2_effect_outbox (
            effect_id, command_id, thread_id, effect_type, payload_json, status,
            attempt_count, available_at, created_at, updated_at
          ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6, ?6, ?6)",
        rusqlite::params![
            effect_id,
            format!("cmd:{effect_id}"),
            input["threadId"].as_str().unwrap(),
            input["effectType"].as_str().unwrap(),
            input["payloadJson"].as_str().unwrap(),
            at
        ],
    )
    .unwrap();
    json!(null)
}

fn run_claim_next(conn: &Connection, at: &str, input: &Value) -> Value {
    let options = ClaimOptions {
        worker_id: input["workerId"].as_str().unwrap().to_owned(),
        exclude_restart_continuations: input
            .get("excludeRestartContinuations")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_running_title_generations: max_running_title_generations(input),
    };
    effect_worker::claim_next(conn, at, &options)
        .unwrap_or_else(|error| panic!("claimNext: {error}"))
        .map_or(Value::Null, |effect| effect.to_json())
}

fn run_next_claimable_at(conn: &Connection, input: &Value) -> Value {
    let options = NextClaimableOptions {
        max_running_title_generations: max_running_title_generations(input),
    };
    effect_worker::next_claimable_at(conn, &options)
        .unwrap_or_else(|error| panic!("nextClaimableAt: {error}"))
        .map_or(Value::Null, Value::String)
}

fn run_settle(conn: &Connection, at: &str, op: &str, input: &Value) -> Value {
    let effect_id = input["effectId"].as_str().unwrap();
    let worker_id = input["workerId"].as_str().unwrap();
    let settled = match op {
        "succeed" => effect_worker::succeed(conn, at, effect_id, worker_id),
        "retry" => effect_worker::retry(
            conn,
            at,
            effect_id,
            worker_id,
            input["error"].as_str().unwrap(),
            input["delayMs"].as_i64().unwrap(),
        ),
        _ => effect_worker::fail(
            conn,
            at,
            effect_id,
            worker_id,
            input["error"].as_str().unwrap(),
        ),
    };
    json!(settled.unwrap())
}

fn run_read(conn: &Connection, op: &str, input: &Value) -> Value {
    if op == "get" {
        return effect_worker::get(conn, input["effectId"].as_str().unwrap())
            .unwrap()
            .map_or(Value::Null, |effect| effect.to_json());
    }
    let effects =
        effect_worker::list_by_command_id(conn, input["commandId"].as_str().unwrap()).unwrap();
    json!(
        effects
            .iter()
            .map(OutboxEffect::to_json)
            .collect::<Vec<_>>()
    )
}

fn run_cancel_unsettled(conn: &Connection, at: &str, input: &Value) -> Value {
    let effect_types: Vec<&str> = input["effectTypes"]
        .as_array()
        .unwrap()
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
        .unwrap();
    let cancelled = effect_worker::cancel_unsettled(
        conn,
        at,
        input["threadId"].as_str().unwrap(),
        &effect_types,
        input["reason"].as_str().unwrap(),
    )
    .unwrap();
    json!(cancelled)
}

fn replay_step(conn: &Connection, index: usize, step: &Value) -> Value {
    let at = step["at"]
        .as_str()
        .unwrap_or_else(|| panic!("step {index} has no clock"));
    let op = step["op"]
        .as_str()
        .unwrap_or_else(|| panic!("step {index} has no op"));
    let input = &step["input"];
    match op {
        "enqueue" => run_enqueue(conn, at, input),
        "insertRaw" => run_insert_raw(conn, at, input),
        "claimNext" => run_claim_next(conn, at, input),
        "nextClaimableAt" => run_next_claimable_at(conn, input),
        "succeed" | "retry" | "fail" => run_settle(conn, at, op, input),
        "get" | "listByCommandId" => run_read(conn, op, input),
        "cancelUnsettled" => run_cancel_unsettled(conn, at, input),
        "reconcileAfterProcessLoss" => {
            let outcome = recovery::reconcile_after_process_loss(conn, at).unwrap();
            serde_json::to_value(outcome).unwrap()
        }
        "pruneSettled" => json!(effect_worker::prune_settled(conn, at).unwrap()),
        other => panic!("step {index}: unknown op {other}"),
    }
}

#[test]
fn replays_every_effect_outbox_golden_step() {
    let fixture = t3_parity_harness::load_golden_json("orchestration/effect_outbox_cases.json");
    let steps = fixture["steps"]
        .as_array()
        .unwrap_or_else(|| panic!("the fixture has no steps: {fixture}"));
    assert!(!steps.is_empty(), "the fixture must carry steps");
    let conn = fresh_database();
    for (index, step) in steps.iter().enumerate() {
        let op = step["op"].as_str().unwrap();
        let expected = &step["output"];
        let actual = replay_step(&conn, index, step);
        assert_eq!(&actual, expected, "step {index} ({op}) output");
        let rows = table_rows(&conn);
        assert_eq!(
            rows.as_slice(),
            step["rows"].as_array().unwrap().as_slice(),
            "step {index} ({op}) rows"
        );
    }
    assert_eq!(
        steps.len(),
        29,
        "the fixture gained steps; update the replay count"
    );
}

struct OkExecutor;

impl EffectExecutor for OkExecutor {
    // reason: the trait pins `impl Future`, so `async fn` cannot match it.
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        _effect: &OutboxEffect,
        _will_retry: bool,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        async move { Ok(()) }
    }
}

struct FailingExecutor {
    error: String,
    calls: Mutex<Vec<(String, bool)>>,
}

impl EffectExecutor for FailingExecutor {
    // reason: the trait pins `impl Future`, so `async fn` cannot match it.
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        effect: &OutboxEffect,
        will_retry: bool,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        async move {
            self.calls
                .lock()
                .unwrap()
                .push((effect.id.clone(), will_retry));
            Err(self.error.clone())
        }
    }
}

struct SharedExecutor(Arc<FailingExecutor>);

impl EffectExecutor for SharedExecutor {
    // reason: the trait pins `impl Future`, so `async fn` cannot match it.
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        effect: &OutboxEffect,
        will_retry: bool,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        let inner = Arc::clone(&self.0);
        async move { inner.execute(effect, will_retry).await }
    }
}

fn clock_from(epoch: Arc<AtomicI64>) -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(move || {
        let millis = epoch.load(SeqCst);
        DateTimeUtc::from_epoch_millis(millis)
            .expect("the test clock stays inside the Date range")
            .to_iso_string()
    })
}

fn start_epoch() -> i64 {
    DateTimeUtc::parse(EPOCH_START).unwrap().epoch_millis()
}

fn iso(millis: i64) -> String {
    DateTimeUtc::from_epoch_millis(millis)
        .unwrap()
        .to_iso_string()
}

async fn migrate_pool(pool: &SqlitePool) {
    pool.write(t3_sqlite::migrations::run_all).await.unwrap();
}

async fn run_job<T: Send + 'static>(
    pool: &SqlitePool,
    job: impl FnOnce(&mut Connection) -> Result<T, EffectOutboxError> + Send + 'static,
) -> T {
    let (value, failure) = pool
        .write(move |conn| {
            Ok(match job(conn) {
                Ok(value) => (Some(value), None),
                Err(error) => (None, Some(error)),
            })
        })
        .await
        .unwrap();
    if let Some(error) = failure {
        panic!("outbox job failed: {error}");
    }
    value.expect("the job ran because the pool write succeeded")
}

fn pending_pool_effect(id: &str) -> PendingEffect {
    PendingEffect {
        id: id.to_owned(),
        command_id: format!("cmd:{id}"),
        thread_id: "thread-a".to_owned(),
        request: json!({ "type": "scheduled-tasks.cleanup" }),
        available_at: None,
    }
}

async fn retry_state(pool: &SqlitePool) -> (String, i64, String, Option<String>) {
    run_job(pool, |conn| {
        Ok(conn.query_row(
            "SELECT status, attempt_count, available_at, last_error
             FROM orchestration_v2_effect_outbox WHERE effect_id = 'effect-retry'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?)
    })
    .await
}

#[tokio::test]
async fn worker_succeeds_and_drains() {
    let dir = tempfile::tempdir().unwrap();
    let pool = Arc::new(SqlitePool::open(dir.path().join("statev2.sqlite"), 1).unwrap());
    migrate_pool(&pool).await;
    let epoch = Arc::new(AtomicI64::new(start_epoch()));
    let worker = EffectWorker::new(
        Arc::clone(&pool),
        OkExecutor,
        "worker-test".to_owned(),
        None,
        clock_from(Arc::clone(&epoch)),
    );
    run_job(&pool, |conn| {
        effect_worker::enqueue(conn, EPOCH_START, &[pending_pool_effect("effect-ok")])
    })
    .await;

    assert!(worker.run_once().await.unwrap(), "the effect settled");
    let row: (String, Option<String>, Option<String>) = run_job(&pool, |conn| {
        Ok(conn.query_row(
            "SELECT status, last_error, completed_at FROM orchestration_v2_effect_outbox
             WHERE effect_id = 'effect-ok'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?)
    })
    .await;
    assert_eq!(
        row,
        ("succeeded".to_owned(), None, Some(EPOCH_START.to_owned()))
    );

    run_job(&pool, |conn| {
        effect_worker::enqueue(
            conn,
            EPOCH_START,
            &[
                pending_pool_effect("effect-ok-2"),
                pending_pool_effect("effect-ok-3"),
            ],
        )
    })
    .await;
    assert_eq!(
        worker.drain(2).await.unwrap(),
        2,
        "drain settles both effects"
    );
    assert!(
        !worker.run_once().await.unwrap(),
        "nothing is left to claim"
    );
}

#[tokio::test]
async fn worker_retries_with_backoff_then_dead_letters() {
    let dir = tempfile::tempdir().unwrap();
    let pool = Arc::new(SqlitePool::open(dir.path().join("statev2.sqlite"), 1).unwrap());
    migrate_pool(&pool).await;
    let epoch = Arc::new(AtomicI64::new(start_epoch()));
    let executor = Arc::new(FailingExecutor {
        error: "boom".to_owned(),
        calls: Mutex::new(Vec::new()),
    });
    let worker = EffectWorker::new(
        Arc::clone(&pool),
        SharedExecutor(Arc::clone(&executor)),
        "worker-test".to_owned(),
        None,
        clock_from(Arc::clone(&epoch)),
    );
    run_job(&pool, |conn| {
        effect_worker::enqueue(conn, EPOCH_START, &[pending_pool_effect("effect-retry")])
    })
    .await;

    // Attempts 1..=4 retry after 100, 200, 400, 800 ms; attempt 5 dead-letters.
    let mut elapsed = 0_i64;
    for attempt in 1..=4_i64 {
        assert!(
            worker.run_once().await.unwrap(),
            "attempt {attempt} settled into a retry"
        );
        let delay = effect_worker::retry_delay_ms(attempt);
        let row = retry_state(&pool).await;
        assert_eq!(row.0, "pending", "attempt {attempt} requeues the row");
        assert_eq!(row.1, attempt, "attempt {attempt} bumps the counter");
        assert_eq!(
            row.2,
            iso(start_epoch() + elapsed + delay),
            "attempt {attempt} schedules the retry"
        );
        assert_eq!(
            row.3.as_deref(),
            Some("boom"),
            "attempt {attempt} stores the error"
        );
        elapsed += delay;
        epoch.fetch_add(delay, SeqCst);
    }
    assert!(
        worker.run_once().await.unwrap(),
        "attempt 5 settles into the dead letter"
    );
    let row = retry_state(&pool).await;
    assert_eq!(row.0, "failed", "attempt 5 dead-letters the row");
    assert_eq!(row.1, 5, "five attempts ran");
    assert_eq!(
        row.3.as_deref(),
        Some("boom"),
        "the dead letter keeps the error"
    );
    assert_eq!(
        row.2,
        iso(start_epoch() + 1_500),
        "the fail stamps the clock"
    );
    assert!(
        !worker.run_once().await.unwrap(),
        "the dead letter is no longer claimable"
    );
    let calls = executor.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .map(|(_, will_retry)| *will_retry)
            .collect::<Vec<_>>(),
        vec![true, true, true, true, false],
        "will_retry is false only on the last attempt"
    );
}

#[test]
fn golden_rows_keep_the_fixture_column_order() {
    // The fixture rows list columns in table order; the replay compares values only, so pin the
    // order here to catch a schema drift silently comparing different columns.
    let conn = fresh_database();
    let rows = table_rows(&conn);
    assert!(rows.is_empty());
    conn.execute(
        "INSERT INTO orchestration_v2_effect_outbox (
            effect_id, command_id, thread_id, effect_type, payload_json, status, attempt_count,
            available_at, created_at, updated_at
          ) VALUES ('effect-x', 'cmd-x', 'thread-x', 'terminal.cleanup',
            '{\"type\":\"terminal.cleanup\"}', 'pending', 0, ?1, ?1, ?1)",
        rusqlite::params![EPOCH_START],
    )
    .unwrap();
    let rows = table_rows(&conn);
    let keys: Vec<&str> = rows[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "effect_id",
            "command_id",
            "thread_id",
            "effect_type",
            "payload_json",
            "status",
            "attempt_count",
            "available_at",
            "lease_owner",
            "lease_expires_at",
            "created_at",
            "updated_at",
            "completed_at",
            "last_error",
        ]
    );
}
