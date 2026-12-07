//! The server side of provider turns: the event sink that commits provider events and publishes
//! their shell deltas, and the supervised EffectWorker loops that run outbox effects.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use t3_orchestrator::effect_worker::{EffectExecutor, EffectWorker};
use t3_provider::bridge::ProviderEffectExecutor;
use t3_provider::traits::{ProviderError, RuntimeEventSink};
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
}

/// Starts [`EFFECT_WORKER_COUNT`] loops running provider effects through the server's sink.
pub fn start(ctx: &Arc<ServerContext>) -> EffectWorkers {
    EffectWorkers::spawn(ctx, &executor(ctx), EFFECT_WORKER_COUNT)
}

/// The provider executor whose events commit through [`ServerEventSink`].
fn executor(ctx: &Arc<ServerContext>) -> ProviderEffectExecutor<ServerEventSink> {
    ProviderEffectExecutor::new(
        Arc::clone(&ctx.pool),
        Arc::new(ServerEventSink::new(Arc::clone(ctx))),
        Arc::new(|| now_iso().unwrap_or_default()),
    )
}

/// Running EffectWorker loops; [`EffectWorkers::shutdown`] stops and joins every one.
pub struct EffectWorkers {
    stop: watch::Sender<bool>,
    tasks: JoinSet<()>,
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
        Self { stop, tasks }
    }

    /// Signals every loop to stop after its current effect and waits up to `grace`, then aborts.
    pub async fn shutdown(mut self, grace: Duration) {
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
    use std::time::Duration;

    use serde_json::json;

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
}
