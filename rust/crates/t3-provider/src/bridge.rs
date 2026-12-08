//! The EffectWorker bridge: `ProviderEffectExecutor` runs `provider-turn.start` effects through
//! the registered driver and commits the projected domain events, and
//! `SqliteRuntimeEventSink` is the `RuntimeEventSink` that writes them through the event sink.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::task::JoinSet;

use serde_json::Value;
use t3_orchestrator::effect_worker::{EffectExecutor, OutboxEffect};
use t3_orchestrator::event_sink;
use t3_sqlite::pool::SqlitePool;
use t3_sqlite::queries::projects::list_project_rows;
use t3_sqlite::queries::thread_detail::{MissingForkSource, load_thread_projection};
use tokio::sync::{mpsc, watch};

use crate::drivers::{ApprovalBroker, ApprovalDecision};
use crate::registry::{self, DriverHandle};
use crate::traits::{
    ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest, RuntimeEventSink,
};

/// The effect types the executor serves; anything else is an unsupported effect type.
const START_EFFECT: &str = "provider-turn.start";
const INTERRUPT_EFFECT: &str = "provider-turn.interrupt";
const RESPOND_EFFECT: &str = "runtime-request.respond";

/// The running turn of one run: how its interrupt reaches the driver, and the ids a
/// `provider-turn.interrupt` payload carries.
struct ActiveTurn {
    /// Flips the driver's cooperative interrupt flag.
    interrupt: watch::Sender<bool>,
    /// The app thread id of the running turn.
    thread_id: String,
    /// The run's provider thread id, from the run record of the planning projection.
    provider_thread_id: String,
    /// The projected provider turn id, set when the turn starts.
    provider_turn_id: Option<String>,
    /// The provider session id the projector stamps, set on the first session event.
    provider_session_id: Option<String>,
}

/// The lock that keeps a poisoned lock from failing a turn.
fn lock_or_recover<T>(mutex: &StdMutex<T>) -> Result<std::sync::MutexGuard<'_, T>, String> {
    mutex
        .lock()
        .map_err(|_| "the interrupt registry is poisoned".to_owned())
}

/// A registry lock that treats a poisoned mutex as a healthy one: the map is still consistent.
fn recover<'a, T>(
    locked: Result<
        std::sync::MutexGuard<'a, T>,
        std::sync::PoisonError<std::sync::MutexGuard<'a, T>>,
    >,
) -> std::sync::MutexGuard<'a, T> {
    locked.unwrap_or_else(std::sync::PoisonError::into_inner)
}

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
    interrupts: Arc<StdMutex<HashMap<String, ActiveTurn>>>,
    tasks: Arc<StdMutex<JoinSet<()>>>,
    replay_chunk_delay: Option<Duration>,
    approvals: ApprovalBroker,
    resolver: Option<InstanceResolver>,
}

/// Runs the configured resolver on the blocking pool: resolvers may read settings from disk.
async fn resolve_configured(
    resolver: Option<InstanceResolver>,
    instance_id: &str,
    approvals: &ApprovalBroker,
) -> Option<DriverHandle> {
    let resolve = resolver?;
    let (id, broker) = (instance_id.to_owned(), approvals.clone());
    tokio::task::spawn_blocking(move || resolve(&id, &broker))
        .await
        .ok()
        .flatten()
}

/// Resolves a configured provider instance to its driver before the built-in defaults apply.
pub type InstanceResolver =
    Arc<dyn Fn(&str, &ApprovalBroker) -> Option<DriverHandle> + Send + Sync>;

impl<S: RuntimeEventSink> Clone for ProviderEffectExecutor<S> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            sink: self.sink.clone(),
            clock: self.clock.clone(),
            interrupts: self.interrupts.clone(),
            tasks: self.tasks.clone(),
            replay_chunk_delay: self.replay_chunk_delay,
            approvals: self.approvals.clone(),
            resolver: self.resolver.clone(),
        }
    }
}

impl<S: RuntimeEventSink + 'static> ProviderEffectExecutor<S> {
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
            tasks: Arc::new(StdMutex::new(JoinSet::new())),
            replay_chunk_delay: None,
            approvals: ApprovalBroker::new(),
            resolver: None,
        }
    }

    /// Resolves configured instances (for example `devReplay` over ACP) through `resolver`
    /// first; instances it returns `None` for keep their built-in driver.
    #[must_use]
    pub fn with_instance_resolver(mut self, resolver: InstanceResolver) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// The broker every driver of this executor registers approval requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    /// Aborts every spawned turn task and waits for each to finish, so a server shutdown leaves
    /// no turn behind and no task commits after this returns.
    pub async fn shutdown(&self) {
        // Take the set out of the mutex: no guard may live across an `.await`.
        let mut tasks = std::mem::take(&mut *recover(self.tasks.lock()));
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        // An aborted task drops its interrupt guard only when the runtime next polls it.
        recover(self.interrupts.lock()).clear();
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
            .ok_or_else(|| state_missing(&format!("thread {thread_id} has no projection")))?;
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
        let provider_thread_id = projection
            .get("runs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|run| run.get("id").and_then(Value::as_str) == Some(run_id.as_str()))
            .and_then(|run| run.get("providerThreadId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let (events_tx, events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
        let (interrupt_tx, interrupt_rx) = watch::channel(false);
        lock_or_recover(&self.interrupts)?.insert(
            run_id.clone(),
            ActiveTurn {
                interrupt: interrupt_tx,
                thread_id: thread_id.clone(),
                provider_thread_id,
                provider_turn_id: None,
                provider_session_id: None,
            },
        );

        let replay_chunk_delay = self.replay_chunk_delay;
        let approvals = self.approvals.clone();
        let resolver = self.resolver.clone();
        let request_for_driver = turn_request.clone();
        let driver_task = tokio::spawn(async move {
            let instance_id = request_for_driver.provider_instance_id.as_str();
            let configured = resolve_configured(resolver, instance_id, &approvals).await;
            let Some(driver) = configured.or_else(|| {
                DriverHandle::for_instance(instance_id, &approvals, replay_chunk_delay)
            }) else {
                return Err(ProviderError::UnknownInstance(
                    request_for_driver.provider_instance_id.clone(),
                ));
            };
            driver
                .run_turn(request_for_driver.clone(), events_tx, interrupt_rx)
                .await
        });

        // The effect settles now: the turn outlives the effect, so a later `provider-turn.interrupt`
        // of the same thread stays claimable.
        let mut tasks = lock_or_recover(&self.tasks)?;
        // Reap finished turns so a long server never grows the set.
        while tasks.try_join_next().is_some() {}
        tasks.spawn(drive_turn(
            TurnDrive {
                sink: Arc::clone(&self.sink),
                interrupts: Arc::clone(&self.interrupts),
                clock: Arc::clone(&self.clock),
                thread_id,
                run_id,
                request: turn_request,
            },
            events_rx,
            driver_task,
        ));
        Ok(())
    }

    fn interrupt_turn(&self, effect: &OutboxEffect) -> Result<(), String> {
        let request = &effect.request;
        let run_id = request
            .get("runId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let provider_turn_id = request
            .get("providerTurnId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let provider_thread_id = request
            .get("providerThreadId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let interrupts = lock_or_recover(&self.interrupts)?;
        // TS plans an interrupt with the provider ids only; the run id is the explicit form.
        let target = if let Some(run_id) = &run_id {
            interrupts.get(run_id)
        } else if let Some(provider_turn_id) = &provider_turn_id {
            interrupts
                .values()
                .find(|turn| turn.provider_turn_id.as_deref() == Some(provider_turn_id.as_str()))
        } else if let Some(provider_thread_id) = &provider_thread_id {
            interrupts
                .values()
                .find(|turn| &turn.provider_thread_id == provider_thread_id)
        } else {
            None
        };
        match target {
            Some(turn) => {
                let _ = turn.interrupt.send(true);
                Ok(())
            }
            None => Err(ProviderError::TurnNotActive.to_string()),
        }
    }
}

/// Everything one spawned turn needs: the shared sinks, its thread, run and driver request.
struct TurnDrive<S: RuntimeEventSink> {
    sink: Arc<S>,
    interrupts: Arc<StdMutex<HashMap<String, ActiveTurn>>>,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
    thread_id: String,
    run_id: String,
    request: ProviderTurnRequest,
}

/// Drives one turn off the effect worker: projects, commits and then settles the thread.
async fn drive_turn<S: RuntimeEventSink>(
    drive: TurnDrive<S>,
    mut events: mpsc::UnboundedReceiver<ProviderRuntimeEvent>,
    driver_task: tokio::task::JoinHandle<Result<(), ProviderError>>,
) {
    let TurnDrive {
        sink,
        interrupts,
        clock,
        thread_id,
        run_id,
        request,
    } = drive;
    // Aborting the task (a server shutdown) drops this guard, which forgets the active turn.
    let guard = TurnGuard {
        interrupts: Arc::clone(&interrupts),
        run_id: run_id.clone(),
        driver: driver_task.abort_handle(),
    };
    let mut projector = crate::events::TurnProjector::new(
        request.clone(),
        Box::new(id_allocator(run_id.clone())),
        clock,
    );
    let mut terminal = false;
    let mut outcome = Ok(());
    while let Some(event) = events.recv().await {
        if matches!(
            event,
            ProviderRuntimeEvent::TurnCompleted { .. }
                | ProviderRuntimeEvent::TurnInterrupted
                | ProviderRuntimeEvent::TurnFailed { .. }
        ) {
            terminal = true;
        }
        if let ProviderRuntimeEvent::TurnStarted { native_turn_id } = &event {
            let turn_id = crate::events::join_id(
                "provider-turn",
                &["provider", &request.driver, "native-turn", native_turn_id],
            );
            let mut interrupts = recover(interrupts.lock());
            if let Some(turn) = interrupts.get_mut(&run_id) {
                turn.provider_turn_id = Some(turn_id);
            }
        }
        let names_a_session = matches!(
            event,
            ProviderRuntimeEvent::SessionReady { .. } | ProviderRuntimeEvent::TurnStarted { .. }
        );
        let events = projector.project(&event);
        // The projector builds the session record while projecting, so read it afterwards.
        if let Some(provider_session_id) = names_a_session
            .then(|| projector.provider_session_id())
            .flatten()
        {
            let mut interrupts = recover(interrupts.lock());
            if let Some(turn) = interrupts.get_mut(&run_id) {
                turn.provider_session_id = Some(provider_session_id);
            }
        }
        if events.is_empty() {
            continue;
        }
        if let Err(error) = sink.commit(&thread_id, events).await {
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
    // A turn that died before its terminal event would leave the run `running` forever.
    if let Some(message) = outcome.clone().err() {
        if terminal {
            tracing::warn!(target: "t3_provider::bridge", "turn {run_id} failed after its terminal event: {message}");
        } else {
            let failed = projector.project(&ProviderRuntimeEvent::TurnFailed { message });
            if let Err(error) = sink.commit(&thread_id, failed).await {
                tracing::warn!(target: "t3_provider::bridge", "the synthetic turn failure of {run_id} did not commit: {error}");
            }
        }
    }
    drop(guard);
    sink.turn_settled(&thread_id).await;
}

/// Forgets a turn's registry entry however the turn ends, including when its task is aborted.
struct TurnGuard {
    interrupts: Arc<StdMutex<HashMap<String, ActiveTurn>>>,
    run_id: String,
    driver: tokio::task::AbortHandle,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        // The driver runs on its own task, so an aborted drive must stop it explicitly.
        self.driver.abort();
        if let Ok(mut interrupts) = self.interrupts.lock() {
            interrupts.remove(&self.run_id);
        }
    }
}

/// The failure text the EffectWorker treats as "the run's state row is gone" (never retried).
fn state_missing(message: &str) -> String {
    format!("{PROVIDER_TURN_START_STATE_MISSING}: {message}")
}

const PROVIDER_TURN_START_STATE_MISSING: &str = "ProviderTurnStartRunStateMissingError";

impl<S: RuntimeEventSink + 'static> EffectExecutor for ProviderEffectExecutor<S> {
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
                RESPOND_EFFECT => self.respond_to_request(&effect),
                other => Err(format!("Unsupported effect type {other}")),
            }
        }
    }
}

impl<S: RuntimeEventSink + 'static> ProviderEffectExecutor<S> {
    /// Delivers one approval decision to the instance's broker; a request the server no longer
    /// holds as pending is reported as a failed effect.
    fn respond_to_request(&self, effect: &OutboxEffect) -> Result<(), String> {
        let request_id = effect
            .request
            .get("requestId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Runtime request effect has no requestId".to_owned())?;
        let thread_id = effect.thread_id.as_str();
        let provider_session_id = effect
            .request
            .get("providerSessionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Only a running turn of this thread, on the very provider session the effect names,
        // may answer: a stale effect never resolves another turn's approval.
        let interrupts = lock_or_recover(&self.interrupts)?;
        let running = interrupts
            .values()
            .filter(|turn| turn.thread_id == thread_id)
            .count();
        // A thread with a running turn only answers on the session that turn asked from; a thread
        // without one falls through to the broker, which rejects an unknown request.
        let session_matches = running == 0
            || interrupts.values().any(|turn| {
                turn.thread_id == thread_id
                    && turn.provider_session_id.as_deref() == provider_session_id.as_deref()
            });
        drop(interrupts);
        if !session_matches {
            return Err(format!(
                "Runtime request {request_id} is not pending in this server"
            ));
        }
        let decision = match effect.request.get("decision").and_then(Value::as_str) {
            Some("acceptForSession" | "acceptAlways") => ApprovalDecision::AcceptForSession,
            Some("decline") => ApprovalDecision::Decline,
            Some("cancel") => ApprovalDecision::Cancel,
            // `accept`, and an answer without a decision, allow the one action.
            _ => ApprovalDecision::Accept,
        };
        if self.approvals.resolve(thread_id, request_id, decision) {
            Ok(())
        } else {
            Err(format!(
                "Runtime request {request_id} is not pending in this server"
            ))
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
        .ok_or_else(|| state_missing(&format!("thread {thread_id} has no projection")))?;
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
        .ok_or_else(|| state_missing(&format!("run {run_id} is not in the thread projection")))?;
    if !runs
        .iter()
        .any(|run| run.get("id").and_then(Value::as_str) == Some(run_id))
    {
        return Err(state_missing(&format!(
            "run {run_id} is not in the thread projection"
        )));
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
        resume: provider_thread_native_id(projection, run_id),
    })
}

/// The `ProviderTurnRequest` the bridge drives for `run_id`: integration tests use it to
/// inspect the resume id a later run of the thread would carry.
#[must_use = "the turn request the bridge drives"]
pub fn turn_request_for(
    projection: &serde_json::Map<String, Value>,
    thread_id: &str,
    run_id: &str,
    cwd: Option<String>,
) -> Result<ProviderTurnRequest, String> {
    build_turn_request(projection, thread_id, run_id, cwd)
}

/// The provider-native thread id to resume: the run's provider thread's `nativeThreadRef.nativeId`
/// when the thread already has one; the first turn resumes nothing.
fn provider_thread_native_id(
    projection: &serde_json::Map<String, Value>,
    run_id: &str,
) -> Option<String> {
    projection
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|run| run.get("id").and_then(Value::as_str) == Some(run_id))
        .and_then(|run| run.get("providerThreadId").and_then(Value::as_str))
        .and_then(|provider_thread_id| {
            projection
                .get("providerThreads")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|thread| thread.get("id").and_then(Value::as_str) == Some(provider_thread_id))
                .and_then(|thread| thread.pointer("/nativeThreadRef/nativeId"))
                .and_then(Value::as_str)
        })
        .map(str::to_owned)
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
