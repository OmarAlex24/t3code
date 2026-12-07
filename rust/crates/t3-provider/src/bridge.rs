//! The EffectWorker bridge: `ProviderEffectExecutor` runs `provider-turn.start` effects through
//! the registered driver and commits the projected domain events, and
//! `SqliteRuntimeEventSink` is the `RuntimeEventSink` that writes them through the event sink.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::Value;
use t3_orchestrator::effect_worker::{EffectExecutor, OutboxEffect};
use t3_orchestrator::event_sink;
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::projects::list_project_rows;
use t3_sqlite::queries::thread_detail::{MissingForkSource, load_thread_projection};
use tokio::sync::{mpsc, watch};

use crate::registry::{self, DEV_REPLAY_DRIVER};
use crate::replay::ReplayDriver;
use crate::traits::{
    ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest, RuntimeEventSink,
};

/// The effect types the executor serves; anything else is an unsupported effect type.
const START_EFFECT: &str = "provider-turn.start";
const INTERRUPT_EFFECT: &str = "provider-turn.interrupt";

/// Runs provider turn effects against the registered drivers and commits their projected events.
///
/// `provider-turn.start` loads the thread projection, rebuilds the `ProviderTurnRequest`, drives
/// the driver and commits one `sink.commit` per runtime event. `provider-turn.interrupt` flips
/// the running turn's interrupt flag; a missing flag fails with
/// [`ProviderError::TurnNotActive`], which the EffectWorker treats as non-retryable.
pub struct ProviderEffectExecutor<S: RuntimeEventSink> {
    pool: Arc<SqlitePool>,
    sink: Arc<S>,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
    interrupts: Arc<StdMutex<HashMap<String, watch::Sender<bool>>>>,
    replay_chunk_delay: Option<Duration>,
}

impl<S: RuntimeEventSink> Clone for ProviderEffectExecutor<S> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            sink: self.sink.clone(),
            clock: self.clock.clone(),
            interrupts: self.interrupts.clone(),
            replay_chunk_delay: self.replay_chunk_delay,
        }
    }
}

impl<S: RuntimeEventSink> ProviderEffectExecutor<S> {
    /// Builds an executor over `pool`, committing through `sink` and stamping with `clock`.
    pub fn new(
        pool: Arc<SqlitePool>,
        sink: Arc<S>,
        clock: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            pool,
            sink,
            clock,
            interrupts: Arc::new(StdMutex::new(HashMap::new())),
            replay_chunk_delay: None,
        }
    }

    /// Delays the replay driver's chunks, so interrupt tests can land mid-stream.
    #[must_use]
    pub fn with_replay_chunk_delay(mut self, replay_chunk_delay: Duration) -> Self {
        self.replay_chunk_delay = Some(replay_chunk_delay);
        self
    }

    async fn start_turn(&self, effect: &OutboxEffect) -> Result<(), String> {
        let request = &effect.request;
        let run_id = request
            .get("runId")
            .and_then(Value::as_str)
            .ok_or_else(|| "provider-turn.start effect has no runId".to_owned())?
            .to_owned();
        let thread_id = effect.thread_id.clone();
        let thread_id_for_read = thread_id.clone();
        let projection = self
            .pool
            .read(move |conn| {
                load_thread_projection(conn, &thread_id_for_read, MissingForkSource::LocalOnly)
            })
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("thread {thread_id} has no projection"))?;
        let worktree = projection
            .get("thread")
            .and_then(|thread| thread.get("worktreePath"))
            .and_then(Value::as_str);
        let cwd = if let Some(path) = worktree {
            Some(path.to_owned())
        } else {
            let project_id = projection
                .get("thread")
                .and_then(|thread| thread.get("projectId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            match project_id {
                Some(project_id) => {
                    let rows = self
                        .pool
                        .read(move |conn| list_project_rows(conn))
                        .await
                        .map_err(|error| error.to_string())?;
                    rows.into_iter()
                        .find(|row| row.project_id == project_id)
                        .map(|row| row.workspace_root)
                }
                None => None,
            }
        };
        let turn_request = build_turn_request(&projection, &thread_id, &run_id, cwd)?;

        let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
        let (interrupt_tx, interrupt_rx) = watch::channel(false);
        self.interrupts
            .lock()
            .map_err(|_| "the interrupt registry is poisoned".to_owned())?
            .insert(run_id.clone(), interrupt_tx);
        let mut projector = crate::events::TurnProjector::new(
            turn_request.clone(),
            Box::new(id_allocator(run_id.clone())),
            self.clock.clone(),
        );

        let replay_chunk_delay = self.replay_chunk_delay;
        let driver_task = tokio::spawn(async move {
            let driver = match turn_request.driver.as_str() {
                DEV_REPLAY_DRIVER => match replay_chunk_delay {
                    Some(delay) => ReplayDriver::new().with_chunk_delay(delay),
                    None => ReplayDriver::new(),
                },
                other => {
                    return Err(ProviderError::UnknownInstance(format!(
                        "no driver serves kind {other}"
                    )));
                }
            };
            driver.run_turn(turn_request, events_tx, interrupt_rx).await
        });
        // A dropped turn (worker shutdown) aborts its driver and forgets its interrupt.
        let _guard = TurnGuard {
            interrupts: Arc::clone(&self.interrupts),
            run_id: run_id.clone(),
            driver: driver_task.abort_handle(),
        };
        let mut outcome = Ok(());
        while let Some(event) = events_rx.recv().await {
            let events = projector.project(&event);
            if events.is_empty() {
                continue;
            }
            if let Err(error) = self.sink.commit(&thread_id, events).await {
                driver_task.abort();
                outcome = Err(error.to_string());
                break;
            }
        }
        match driver_task.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => outcome = Err(error.to_string()),
            Err(error) => {
                outcome = Err(ProviderError::Transport(error.to_string()).to_string());
            }
        }
        outcome
    }

    fn interrupt_turn(&self, effect: &OutboxEffect) -> Result<(), String> {
        let run_id = effect
            .request
            .get("runId")
            .and_then(Value::as_str)
            .ok_or_else(|| "provider-turn.interrupt effect has no runId".to_owned())?;
        let interrupts = self
            .interrupts
            .lock()
            .map_err(|_| "the interrupt registry is poisoned".to_owned())?;
        match interrupts.get(run_id) {
            Some(sender) => {
                let _ = sender.send(true);
                Ok(())
            }
            None => Err(ProviderError::TurnNotActive.to_string()),
        }
    }
}

/// Ends a turn's bookkeeping however the turn ends, including when its future is dropped.
struct TurnGuard {
    interrupts: Arc<StdMutex<HashMap<String, watch::Sender<bool>>>>,
    run_id: String,
    driver: tokio::task::AbortHandle,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.driver.abort();
        if let Ok(mut interrupts) = self.interrupts.lock() {
            interrupts.remove(&self.run_id);
        }
    }
}

impl<S: RuntimeEventSink> EffectExecutor for ProviderEffectExecutor<S> {
    fn execute(
        &self,
        effect: &OutboxEffect,
        _will_retry: bool,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let effect = effect.clone();
        async move {
            let effect_type = effect
                .request
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match effect_type {
                START_EFFECT => self.start_turn(&effect).await,
                INTERRUPT_EFFECT => self.interrupt_turn(&effect),
                other => Err(format!("Unsupported effect type {other}")),
            }
        }
    }
}

/// Rebuilds the `ProviderTurnRequest` from the thread projection and the planned run.
fn build_turn_request(
    projection: &serde_json::Map<String, Value>,
    thread_id: &str,
    run_id: &str,
    cwd: Option<String>,
) -> Result<ProviderTurnRequest, String> {
    let thread = projection
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("thread {thread_id} has no projection"))?;
    let provider_instance_id = thread
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("thread {thread_id} has no provider instance"))?
        .to_owned();
    let driver = registry::provider_drivers()
        .get(&provider_instance_id)
        .cloned()
        .ok_or_else(|| ProviderError::UnknownInstance(provider_instance_id.clone()).to_string())?;
    let runs = projection
        .get("runs")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("run {run_id} is not in the thread projection"))?;
    if !runs
        .iter()
        .any(|run| run.get("id").and_then(Value::as_str) == Some(run_id))
    {
        return Err(format!("run {run_id} is not in the thread projection"));
    }
    let input_text = projection
        .get("turnItems")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|item| {
            item.get("runId").and_then(Value::as_str) == Some(run_id)
                && item.get("type").and_then(Value::as_str) == Some("user_message")
        })
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("run {run_id} has no user message text"))?
        .to_owned();
    let model = thread
        .get("modelSelection")
        .and_then(|model_selection| model_selection.get("model"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(ProviderTurnRequest {
        thread_id: thread_id.to_owned(),
        run_id: run_id.to_owned(),
        provider_instance_id,
        driver,
        cwd,
        input_text,
        model,
        projection: projection.clone(),
    })
}

/// A deterministic, unique-per-turn event id allocator for one run.
fn id_allocator(run_id: String) -> impl FnMut() -> String {
    let mut counter = 0usize;
    move || {
        counter += 1;
        format!("event:{run_id}:{counter}")
    }
}

/// Records a sink failure message in the pool job's outcome slot.
fn record_sink_error(slot: &StdMutex<Option<String>>, message: String) {
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(message);
    }
}

/// Commits provider domain events through [`event_sink::write`] on the pool's writer.
#[derive(Clone)]
pub struct SqliteRuntimeEventSink {
    pool: Arc<SqlitePool>,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
}

impl SqliteRuntimeEventSink {
    /// Builds a sink over `pool`, stamping events with `clock`.
    #[must_use]
    pub fn new(pool: Arc<SqlitePool>, clock: Arc<dyn Fn() -> String + Send + Sync>) -> Self {
        Self { pool, clock }
    }
}

impl RuntimeEventSink for SqliteRuntimeEventSink {
    fn commit(
        &self,
        _thread_id: &str,
        events: Vec<Value>,
    ) -> impl Future<Output = Result<(), ProviderError>> + Send {
        let pool = self.pool.clone();
        let now = (self.clock)();
        async move {
            if events.is_empty() {
                return Ok(());
            }
            // `event_sink::write` fails with `EventSinkError`, which the pool cannot carry;
            // the job records the message in a slot and the pool only reports worker failures.
            let outcome: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
            let slot = outcome.clone();
            pool.write(move |conn| {
                if let Err(error) = event_sink::write(conn, &events, &now) {
                    record_sink_error(&slot, error.to_string());
                }
                Ok(())
            })
            .await
            .map_err(|error| ProviderError::Commit(error.to_string()))?;
            match outcome.lock() {
                Ok(guard) => match guard.as_ref() {
                    Some(message) => Err(ProviderError::Commit(message.clone())),
                    None => Ok(()),
                },
                Err(_) => Ok(()),
            }
        }
    }
}
