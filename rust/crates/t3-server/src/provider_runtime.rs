//! The server side of provider turns: the event sink that commits provider events and publishes
//! their shell deltas, and the supervised EffectWorker loops that run outbox effects.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use t3_orchestrator::effect_worker::{EffectExecutor, EffectWorker, OutboxEffect};
use t3_provider::bridge::ProviderEffectExecutor;
use t3_provider::drivers::ApprovalBroker;
use t3_provider::drivers::acp_driver::{AcpAgentKind, AcpDriver, AcpDriverConfig};
use t3_provider::registry::DriverHandle;
use t3_provider::traits::{ProviderError, RuntimeEventSink};
use t3_pty::protocol::TerminalCloseInput;
use t3_sqlite::error::SqliteError;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::handlers::{ServerContext, now_iso, sink_write_failure, thread_shell_item};

/// How many effects run at once: a running turn must not block its own interrupt.
pub const EFFECT_WORKER_COUNT: usize = 4;

/// Idle loops re-check the outbox this often, so a retry whose backoff ended is picked up.
const IDLE_POLL: Duration = Duration::from_millis(250);

/// Commits provider-side events through the EventSink under the dispatch lock, like a command.
pub struct ServerEventSink {
    ctx: Arc<ServerContext>,
}

impl ServerEventSink {
    /// A sink over the server's pool and shell bus.
    #[must_use]
    pub fn new(ctx: Arc<ServerContext>) -> Self {
        Self { ctx }
    }
}

impl RuntimeEventSink for ServerEventSink {
    async fn commit(&self, thread_id: &str, events: Vec<Value>) -> Result<(), ProviderError> {
        if events.is_empty() {
            return Ok(());
        }
        let _dispatch = self.ctx.shell_bus.dispatch().await;
        let now = now_iso().map_err(|error| ProviderError::Commit(error.to_string()))?;
        let thread_id = thread_id.to_owned();
        let (committed_after, items) = self
            .ctx
            .pool
            .write(move |conn| {
                let committed_after = t3_sqlite::queries::shell::latest_application_sequence(conn)?;
                let stored = t3_orchestrator::event_sink::write(conn, &events, &now)
                    .map_err(|error| sink_write_failure(&error))?;
                let Some(sequence) = stored.last().map(|stored| stored.sequence) else {
                    return Ok((committed_after, Vec::new()));
                };
                let items = t3_sqlite::queries::shell::thread_shells(
                    conn,
                    std::slice::from_ref(&thread_id),
                )?
                .into_iter()
                .map(|shell| thread_shell_item(&shell, sequence))
                .collect::<Vec<Value>>();
                Ok((committed_after, items))
            })
            .await
            .map_err(|error: SqliteError| ProviderError::Commit(error.to_string()))?;
        self.ctx
            .shell_bus
            .publish_after(Some(committed_after), &items)
            .await;
        Ok(())
    }

    async fn turn_settled(&self, thread_id: &str) {
        if let Err(error) = crate::handlers::start_next_queued_run(&self.ctx, thread_id).await {
            tracing::warn!("the queued run of thread {thread_id} did not start: {error}");
        }
    }
}

/// The server's whole effect surface: the thread's four `thread.delete` effects run here, every
/// other effect goes to the provider executor.
#[derive(Clone)]
pub struct ServerEffectExecutor {
    ctx: Arc<ServerContext>,
    provider: Arc<ProviderEffectExecutor<ServerEventSink>>,
}

impl ServerEffectExecutor {
    /// A server executor over `ctx`, delegating to the provider executor.
    #[must_use]
    pub fn new(ctx: Arc<ServerContext>) -> Self {
        Self {
            provider: Arc::new(executor(&ctx)),
            ctx,
        }
    }

    /// Aborts every turn task the provider half spawned.
    pub fn shutdown(&self) {
        self.provider.shutdown();
    }

    /// Delays the replay driver's chunks, so an interrupt test lands mid-stream.
    #[must_use]
    pub fn with_replay_chunk_delay(self, delay: Duration) -> Self {
        let provider = Arc::new(executor(&self.ctx).with_replay_chunk_delay(delay));
        Self {
            ctx: self.ctx,
            provider,
        }
    }
}

impl EffectExecutor for ServerEffectExecutor {
    fn execute(
        &self,
        effect: &OutboxEffect,
        will_retry: bool,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        let effect = effect.clone();
        let ctx = Arc::clone(&self.ctx);
        async move {
            let effect_type = effect
                .request
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match effect_type {
                "terminal.cleanup" => {
                    let thread_id = effect.thread_id.clone();
                    tokio::task::spawn_blocking(move || {
                        ctx.terminals.close(&TerminalCloseInput {
                            thread_id,
                            terminal_id: None,
                            delete_history: Some(true),
                        });
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                    Ok(())
                }
                "scheduled-tasks.cleanup" | "preview.cleanup" | "thread-content.purge" => {
                    // This port stores nothing for those three, so there is nothing to clean.
                    tracing::debug!("{effect_type} has nothing to clean");
                    Ok(())
                }
                _ => self.provider.execute(&effect, will_retry).await,
            }
        }
    }
}

/// Starts [`EFFECT_WORKER_COUNT`] loops running the server's effects.
pub fn start(ctx: &Arc<ServerContext>) -> EffectWorkers {
    let executor = ServerEffectExecutor::new(Arc::clone(ctx));
    let provider = Arc::clone(&executor.provider);
    let shutdown: Box<dyn FnOnce() + Send> = Box::new(move || provider.shutdown());
    EffectWorkers::spawn(ctx, &executor, EFFECT_WORKER_COUNT).with_shutdown_hook(shutdown)
}

/// The provider executor whose events commit through [`ServerEventSink`].
fn executor(ctx: &Arc<ServerContext>) -> ProviderEffectExecutor<ServerEventSink> {
    let settings_path = ctx.paths.state_dir.join("settings.json");
    ProviderEffectExecutor::new(
        Arc::clone(&ctx.pool),
        Arc::new(ServerEventSink::new(Arc::clone(ctx))),
        Arc::new(|| now_iso().unwrap_or_default()),
    )
    .with_instance_resolver(Arc::new(move |instance_id, approvals| {
        configured_acp_instance(&settings_path, instance_id, approvals)
    }))
}

/// How long the resolver waits for the blocking settings read to hand its bytes back.
const SETTINGS_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Reads `settings_path` on the tokio blocking pool: the instance resolver is synchronous (it
/// runs inside the spawned turn task), so the syscall must not run on the async worker.
fn read_settings_bytes(settings_path: &std::path::Path) -> Option<Vec<u8>> {
    let path = settings_path.to_path_buf();
    let (sender, receiver) = std::sync::mpsc::channel();
    let task = tokio::task::spawn_blocking(move || {
        let _ = sender.send(std::fs::read(&path));
    });
    if let Ok(result) = receiver.recv_timeout(SETTINGS_READ_TIMEOUT) {
        result.ok()
    } else {
        task.abort();
        None
    }
}

/// An `acpRegistry` instance `settings.json` configures with a local command, like the TS
/// `Replay (dev)` seed (`config.commandPath` + `config.commandArgs`); read per turn, so a
/// settings change applies to the next turn.
fn configured_acp_instance(
    settings_path: &std::path::Path,
    instance_id: &str,
    approvals: &ApprovalBroker,
) -> Option<DriverHandle> {
    let settings: Value = serde_json::from_slice(&read_settings_bytes(settings_path)?).ok()?;
    let instance = settings.get("providerInstances")?.get(instance_id)?;
    if instance.get("driver").and_then(Value::as_str) != Some("acpRegistry") {
        return None;
    }
    let config = instance.get("config")?;
    let program = config.get("commandPath")?.as_str()?.to_owned();
    let args = config
        .get("commandArgs")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(DriverHandle::Acp(AcpDriver::new(
        AcpDriverConfig {
            agent: AcpAgentKind::AcpRegistry,
            program,
            args,
            ..AcpDriverConfig::default()
        },
        approvals.clone(),
    )))
}

/// Running EffectWorker loops; [`EffectWorkers::shutdown`] stops and joins every one.
pub struct EffectWorkers {
    stop: watch::Sender<bool>,
    tasks: JoinSet<()>,
    shutdown_hook: Option<Box<dyn FnOnce() + Send>>,
}

impl EffectWorkers {
    /// Starts `count` loops sharing `executor`, woken by `ctx.effects_available`.
    pub fn spawn<E>(ctx: &Arc<ServerContext>, executor: &E, count: usize) -> Self
    where
        E: EffectExecutor + Clone + 'static,
    {
        let (stop, stopped) = watch::channel(false);
        let mut tasks = JoinSet::new();
        for index in 0..count {
            let worker = EffectWorker::new(
                Arc::clone(&ctx.pool),
                executor.clone(),
                format!("t3-server-effect-worker-{index}"),
                None,
                Arc::new(|| now_iso().unwrap_or_default()),
            );
            tasks.spawn(run_loop(
                worker,
                Arc::clone(&ctx.effects_available),
                stopped.clone(),
            ));
        }
        Self {
            stop,
            tasks,
            shutdown_hook: None,
        }
    }

    /// Adds the hook `shutdown` runs first, so spawned turn tasks die with the server.
    fn with_shutdown_hook(mut self, hook: Box<dyn FnOnce() + Send>) -> Self {
        self.shutdown_hook = Some(hook);
        self
    }

    /// Aborts every spawned turn task, then signals every loop to stop after its current effect
    /// and waits up to `grace`, then aborts the loops.
    pub async fn shutdown(mut self, grace: Duration) {
        if let Some(hook) = self.shutdown_hook.take() {
            hook();
        }
        let _ = self.stop.send(true);
        let joined = tokio::time::timeout(grace, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        if joined.is_err() {
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
    }
}

async fn run_loop<E: EffectExecutor>(
    worker: EffectWorker<E>,
    available: Arc<tokio::sync::Notify>,
    mut stopped: watch::Receiver<bool>,
) {
    while !*stopped.borrow() {
        let ran = tokio::select! {
            outcome = worker.run_once() => outcome,
            _ = stopped.changed() => break,
        };
        match ran {
            Ok(true) => {}
            Ok(false) => {
                tokio::select! {
                    () = available.notified() => {}
                    () = tokio::time::sleep(IDLE_POLL) => {}
                    _ = stopped.changed() => break,
                }
            }
            Err(error) => {
                tracing::warn!("effect worker failed: {error}");
                tokio::select! {
                    () = tokio::time::sleep(IDLE_POLL) => {}
                    _ = stopped.changed() => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::{Value, json};

    use t3_provider::drivers::ApprovalBroker;
    use t3_provider::registry::DriverHandle;

    use super::{EFFECT_WORKER_COUNT, EffectWorkers};

    use crate::test_support::{call, test_context};

    /// Creates a project and a `devReplay` thread, dispatches one message, and answers its
    /// sequence.
    async fn dispatch_turn(router: &t3_rpc::server::RpcRouter, workspace: &std::path::Path) -> i64 {
        call(
            router,
            "projects.mutate",
            json!({
                "type": "project.create",
                "commandId": "cmd-project",
                "projectId": "project-turn",
                "title": "Turn",
                "workspaceRoot": workspace.display().to_string(),
            }),
        )
        .await
        .expect("the project is created");
        call(
            router,
            "orchestration.dispatchCommand",
            json!({
                "type": "thread.create",
                "createdBy": "user",
                "creationSource": "web",
                "commandId": "cmd-thread",
                "threadId": "thread-turn",
                "projectId": "project-turn",
                "title": "Turn",
                "modelSelection": { "instanceId": "devReplay", "model": "showcase" },
                "runtimeMode": "full-access",
                "interactionMode": "default",
                "branch": null,
                "worktreePath": null,
            }),
        )
        .await
        .expect("the thread is created");
        let dispatched = call(
            router,
            "orchestration.dispatchCommand",
            json!({
                "type": "message.dispatch",
                "createdBy": "user",
                "creationSource": "web",
                "commandId": "cmd-message",
                "threadId": "thread-turn",
                "messageId": "message-turn",
                "text": "ping",
                "attachments": [],
                "dispatchMode": { "type": "start_immediately" },
            }),
        )
        .await
        .expect("the message is dispatched");
        dispatched["sequence"].as_i64().expect("a sequence")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dispatched_message_runs_a_replay_turn_and_the_workers_stop_cleanly() {
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let ctx = test_context(home.path());
        let router = crate::handlers::rpc_router(&ctx);
        let (_, mut deltas, _) = ctx.shell_bus.subscribe(0).await;
        let workers = super::EffectWorkers::spawn(&ctx, &super::executor(&ctx), 2);

        let dispatched_at = dispatch_turn(&router, workspace.path()).await;

        let settled = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let Ok(delta) = deltas.recv().await else {
                    continue;
                };
                let after = delta["sequence"].as_i64().unwrap_or_default() > dispatched_at;
                if after && delta["thread"]["latestRunCompletedAt"].is_string() {
                    return delta;
                }
            }
        })
        .await
        .expect("the turn settles and publishes its shell delta");
        assert_eq!(settled["thread"]["id"], "thread-turn", "case {settled}");

        let projection = call(
            &router,
            "orchestration.getThreadProjection",
            json!({ "threadId": "thread-turn" }),
        )
        .await
        .expect("the projection reads");
        let assistant = projection["turnItems"]
            .as_array()
            .expect("turn items")
            .iter()
            .find(|item| item["type"] == "assistant_message")
            .cloned()
            .expect("an assistant message");
        assert_eq!(
            assistant["text"], "Replay (dev) received: ping",
            "case {assistant}"
        );
        assert_eq!(
            projection["runs"][0]["status"], "completed",
            "case {projection}"
        );

        let stopped = tokio::time::timeout(
            Duration::from_secs(5),
            workers.shutdown(Duration::from_secs(2)),
        )
        .await;
        assert!(
            stopped.is_ok(),
            "case every worker loop stops within the grace"
        );
    }

    /// Creates a project and a `devReplay` thread and returns the thread's projection.
    async fn open_thread(router: &t3_rpc::server::RpcRouter, workspace: &std::path::Path) -> Value {
        call(
            router,
            "projects.mutate",
            json!({
                "type": "project.create",
                "commandId": "cmd-project-queue",
                "projectId": "project-queue",
                "title": "Queue",
                "workspaceRoot": workspace.display().to_string(),
            }),
        )
        .await
        .expect("the project is created");
        call(
            router,
            "orchestration.dispatchCommand",
            json!({
                "type": "thread.create",
                "createdBy": "user",
                "creationSource": "web",
                "commandId": "cmd-thread-queue",
                "threadId": "thread-queue",
                "projectId": "project-queue",
                "title": "Queue",
                "modelSelection": { "instanceId": "devReplay", "model": "showcase" },
                "runtimeMode": "full-access",
                "interactionMode": "default",
                "branch": null,
                "worktreePath": null,
            }),
        )
        .await
        .expect("the thread is created");
        projection(router).await
    }

    /// The thread projection as `orchestration.getThreadProjection` reports it.
    async fn projection(router: &t3_rpc::server::RpcRouter) -> Value {
        call(
            router,
            "orchestration.getThreadProjection",
            json!({ "threadId": "thread-queue" }),
        )
        .await
        .expect("the projection reads")
    }

    /// Awaits the first `poll()` that answers `Some`, at most `budget`; `None` on timeout.
    async fn poll_until<T, F, Fut>(budget: Duration, step: Duration, mut poll: F) -> Option<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Option<T>>,
    {
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            if let Some(value) = poll().await {
                return Some(value);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(step).await;
        }
    }

    /// Dispatches one message of `text` with `dispatch_mode` under its own command id.
    async fn dispatch_message(
        router: &t3_rpc::server::RpcRouter,
        index: u32,
        text: &str,
        dispatch_mode: Value,
    ) {
        let dispatched = call(
            router,
            "orchestration.dispatchCommand",
            json!({
                "type": "message.dispatch",
                "createdBy": "user",
                "creationSource": "web",
                "commandId": format!("cmd-message-{index}"),
                "threadId": "thread-queue",
                "messageId": format!("message-queue-{index}"),
                "text": text,
                "attachments": [],
                "dispatchMode": dispatch_mode,
            }),
        )
        .await;
        assert!(dispatched.is_ok(), "case message {index}: {dispatched:?}");
    }

    /// The outbox rows of `thread_id`, by effect type.
    async fn effects_of(ctx: &crate::handlers::ServerContext) -> Vec<(String, String)> {
        ctx.pool
            .read(|conn| -> Result<Vec<(String, String)>, t3_sqlite::error::SqliteError> {
                let mut statement = conn.prepare(
                    "SELECT effect_type, status FROM orchestration_v2_effect_outbox WHERE thread_id = ?1",
                )?;
                let rows = statement
                    .query_map(["thread-queue"], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .map(|row| row.expect("a row"))
                    .collect();
                Ok(rows)
            })
            .await
            .expect("the outbox reads")
    }

    /// Enqueues a `provider-turn.interrupt` of the shape the TS `EffectWorker` builds: it names
    /// the provider session, thread and turn but no `runId`.
    async fn enqueue_interrupt(
        ctx: &crate::handlers::ServerContext,
        session_id: &str,
        provider_thread_id: &str,
        turn_id: &str,
    ) {
        let session_id = session_id.to_owned();
        let provider_thread_id = provider_thread_id.to_owned();
        let turn_id = turn_id.to_owned();
        let now = t3_contracts::DateTimeUtc::from_epoch_millis(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| i64::try_from(since.as_millis()).expect("millis fit an i64"))
                .expect("the epoch in millis"),
        )
        .expect("now")
        .to_iso_string();
        ctx.pool
            .write(move |conn| {
                t3_orchestrator::effect_worker::enqueue(
                    conn,
                    &now,
                    &[t3_orchestrator::effect_worker::PendingEffect {
                        id: "effect-interrupt-1".to_owned(),
                        command_id: "cmd-interrupt-1".to_owned(),
                        thread_id: "thread-queue".to_owned(),
                        request: json!({
                            "type": "provider-turn.interrupt",
                            "providerSessionId": session_id,
                            "providerThreadId": provider_thread_id,
                            "providerTurnId": turn_id,
                        }),
                        available_at: None,
                    }],
                )
                .map_err(|error| t3_sqlite::error::SqliteError::InvalidColumn {
                    column: "request".to_owned(),
                    reason: error.to_string(),
                })
            })
            .await
            .expect("the interrupt effect enqueues");
        ctx.effects_available.notify_waiters();
    }

    /// A running turn does not block its own interrupt: the start effect settles while the turn
    /// runs, and a `provider-turn.interrupt` payload without a `runId` still reaches it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_interrupt_is_claimable_while_a_turn_runs() {
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let ctx = test_context(home.path());
        let router = crate::handlers::rpc_router(&ctx);
        let executor = super::ServerEffectExecutor::new(Arc::clone(&ctx))
            .with_replay_chunk_delay(Duration::from_millis(300));
        let workers = EffectWorkers::spawn(&ctx, &executor, 4);

        open_thread(&router, workspace.path()).await;
        dispatch_message(
            &router,
            1,
            "interrupt me please, this reply is long enough that the turn is still streaming well past the second chunk",
            json!({ "type": "start_immediately" }),
        )
        .await;

        let started = poll_until(
            Duration::from_secs(20),
            Duration::from_millis(50),
            || async {
                let current = projection(&router).await;
                let running = current["runs"][0]["status"] == json!("running");
                let has_turn = current["providerTurns"]
                    .as_array()
                    .is_some_and(|turns| !turns.is_empty());
                (running && has_turn).then_some(current)
            },
        )
        .await
        .expect("the turn runs and its provider turn is projected");

        // The start effect settles while the turn is still running (P0-5 root cause A).
        let rows = effects_of(&ctx).await;
        assert!(
            rows.contains(&("provider-turn.start".to_owned(), "succeeded".to_owned())),
            "case the start effect settles while the turn runs: {rows:?}"
        );

        let turn_id = started["providerTurns"][0]["id"]
            .as_str()
            .expect("a turn id")
            .to_owned();
        let provider_thread_id = started["providerTurns"][0]["providerThreadId"]
            .as_str()
            .expect("a provider thread id")
            .to_owned();
        let session_id = started["providerSessions"][0]["id"]
            .as_str()
            .expect("a provider session id")
            .to_owned();
        enqueue_interrupt(&ctx, &session_id, &provider_thread_id, &turn_id).await;

        let interrupted = poll_until(
            Duration::from_secs(10),
            Duration::from_millis(50),
            || async {
                let current = projection(&router).await;
                (current["runs"][0]["status"] == json!("interrupted")).then_some(current)
            },
        )
        .await;
        assert!(interrupted.is_some(), "case the interrupt lands within 10s");
        let interrupted = interrupted.expect("the interrupted projection");
        assert_eq!(
            interrupted["runs"][0]["status"],
            json!("interrupted"),
            "case the interrupted run"
        );

        let rows = effects_of(&ctx).await;
        assert!(
            rows.contains(&("provider-turn.interrupt".to_owned(), "succeeded".to_owned())),
            "case the interrupt effect succeeds: {rows:?}"
        );

        workers.shutdown(Duration::from_secs(2)).await;
    }

    /// A `queue_after_active` message is not stranded: the next run starts when the first ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_queued_message_starts_after_the_active_run() {
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let ctx = test_context(home.path());
        let router = crate::handlers::rpc_router(&ctx);
        let workers = EffectWorkers::spawn(
            &ctx,
            &super::ServerEffectExecutor::new(Arc::clone(&ctx)),
            EFFECT_WORKER_COUNT,
        );

        open_thread(&router, workspace.path()).await;
        dispatch_message(&router, 1, "first", json!({ "type": "start_immediately" })).await;
        dispatch_message(
            &router,
            2,
            "second",
            json!({ "type": "queue_after_active" }),
        )
        .await;

        let settled = poll_until(
            Duration::from_secs(30),
            Duration::from_millis(50),
            || async {
                let current = projection(&router).await;
                let runs = current["runs"].as_array().expect("the runs");
                (runs.len() == 2
                    && runs[0]["status"] == json!("completed")
                    && runs[1]["status"] == json!("completed"))
                .then_some(current)
            },
        )
        .await;
        assert!(settled.is_some(), "case both runs complete within 30s");
        let settled = settled.expect("both runs are completed");
        assert_eq!(
            settled["runs"][1]["status"],
            json!("completed"),
            "case both runs complete"
        );
        let reply = settled["messages"]
            .as_array()
            .expect("the messages")
            .iter()
            .filter(|message| message["role"] == json!("assistant"))
            .find(|message| message["text"] == json!("Replay (dev) received: second"))
            .cloned();
        assert!(
            reply.is_some(),
            "case the second reply: {}",
            settled["messages"]
        );

        workers.shutdown(Duration::from_secs(2)).await;
    }

    /// `thread.delete` closes the thread's terminals and settles all four cleanup effects.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_thread_delete_closes_terminals_and_settles_its_effects() {
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let ctx = test_context(home.path());
        let router = crate::handlers::rpc_router(&ctx);
        let workers = EffectWorkers::spawn(
            &ctx,
            &super::ServerEffectExecutor::new(Arc::clone(&ctx)),
            EFFECT_WORKER_COUNT,
        );

        open_thread(&router, workspace.path()).await;
        let open = ctx
            .terminals
            .open(&t3_pty::protocol::TerminalOpenInput {
                thread_id: "thread-queue".to_owned(),
                terminal_id: "term-1".to_owned(),
                cwd: workspace.path().display().to_string(),
                worktree_path: None,
                cols: None,
                rows: None,
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
            })
            .expect("the terminal opens");
        assert_eq!(open.thread_id, "thread-queue");

        let deleted = call(
            &router,
            "orchestration.dispatchCommand",
            json!({
                "type": "thread.delete",
                "commandId": "cmd-delete-1",
                "threadId": "thread-queue",
            }),
        )
        .await;
        assert!(deleted.is_ok(), "case the delete: {deleted:?}");
        ctx.effects_available.notify_waiters();

        let closed = poll_until(
            Duration::from_secs(10),
            Duration::from_millis(50),
            || async {
                ctx.terminals
                    .observe("thread-queue", "term-1")
                    .err()
                    .map(|_| ())
                    .map(Some)
            },
        )
        .await
        .expect("the terminal closes within 10s");
        assert!(closed.is_some(), "case the terminal is gone");

        let rows = effects_of(&ctx).await;
        for effect_type in [
            "scheduled-tasks.cleanup",
            "terminal.cleanup",
            "preview.cleanup",
            "thread-content.purge",
        ] {
            assert!(
                rows.contains(&(effect_type.to_owned(), "succeeded".to_owned())),
                "case {effect_type} succeeds: {rows:?}"
            );
        }

        workers.shutdown(Duration::from_secs(2)).await;
    }

    /// The instance resolver reads `settings.json` off the async worker and resolves only the
    /// instances that configure an `acpRegistry` driver.
    #[tokio::test]
    async fn the_resolver_reads_settings_for_an_acp_instance_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let approvals = ApprovalBroker::new();

        assert!(
            super::configured_acp_instance(&settings_path, "acpDev", &approvals).is_none(),
            "case a missing settings file"
        );

        std::fs::write(
            &settings_path,
            json!({
                "providerInstances": {
                    "devReplay": { "driver": "replay", "config": {} },
                    "acpDev": {
                        "driver": "acpRegistry",
                        "config": { "commandPath": "node", "commandArgs": ["agent.mjs"] },
                    },
                },
            })
            .to_string(),
        )
        .expect("the settings file is written");

        assert!(
            super::configured_acp_instance(&settings_path, "devReplay", &approvals).is_none(),
            "case a non-acp instance"
        );
        let DriverHandle::Acp(driver) =
            super::configured_acp_instance(&settings_path, "acpDev", &approvals)
                .expect("case the acpRegistry instance resolves")
        else {
            panic!("case the acpRegistry instance resolves to an ACP driver");
        };
        assert_eq!(
            driver.config().program,
            "node",
            "case the configured commandPath"
        );
        assert_eq!(
            driver.config().args,
            vec!["agent.mjs".to_owned()],
            "case the configured commandArgs"
        );
    }

    /// A settings file that is not JSON resolves to no instance instead of failing the read.
    #[tokio::test]
    async fn the_resolver_treats_malformed_settings_as_no_instance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        std::fs::write(&settings_path, "not json").expect("the settings file is written");
        assert!(
            super::configured_acp_instance(&settings_path, "acpDev", &ApprovalBroker::new())
                .is_none(),
            "case malformed settings"
        );
    }
}
