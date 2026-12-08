//! `orchestration.subscribeThread`: the thread view's live stream. Without a replayable
//! `afterSequence` it answers a full `snapshot` at the thread's head sequence, a `synchronized`
//! marker when asked, then every domain event the thread commits after that, as `event` items
//! rebuilt from `orchestration_events` the way `OrchestrationEventStore.rowToV2StoredEvent` does.
//! A replayable `afterSequence` (what `ws.ts`'s `subscribeOrchestrationV2Thread` does) skips the
//! snapshot and replays the events after it instead. Reads are batched so a huge backlog never
//! loads at once, and a shell-bus delta that names another thread never queries at all; this port
//! never sends bounded snapshots, so a client's `accept*` flags are ignored.

use std::sync::Arc;

use futures_util::Stream;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};
use tokio::sync::broadcast;

use crate::handlers::{ServerContext, load_projection};

/// `orchestration.subscribeThread`.
pub const ORCHESTRATION_SUBSCRIBE_THREAD: &str = "orchestration.subscribeThread";

fn stream_failure(thread_id: &str, message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2GetThreadProjectionError",
        "threadId": thread_id,
        "message": format!("Failed to load orchestration V2 thread {thread_id}"),
        "cause": { "message": message },
    }))
}

/// The thread's newest committed sequence, 0 before its first event.
async fn head_sequence(ctx: &ServerContext, thread_id: &str) -> Result<i64, RpcFailure> {
    let owned = thread_id.to_owned();
    ctx.pool
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT MAX(sequence) FROM orchestration_events
                     WHERE application_event_version = 2 AND aggregate_kind = 'thread'
                       AND stream_id = ?1",
                    rusqlite::params![owned],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten()
                .unwrap_or(0))
        })
        .await
        .map_err(|error| stream_failure(thread_id, &error.to_string()))
}

/// How many events one read may load; a full batch means the cursor keeps reading at once.
const EVENT_BATCH_LIMIT: i64 = 500;

/// The thread's domain events after `after`, at most `limit`, as
/// `{ kind: "event", sequence, event }` items in sequence order.
async fn events_after(
    ctx: &ServerContext,
    thread_id: &str,
    after: i64,
    limit: i64,
) -> Result<Vec<(i64, Value)>, RpcFailure> {
    let owned = thread_id.to_owned();
    let rows = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT sequence, event_id, event_type, occurred_at, payload_json, metadata_json
                 FROM orchestration_events
                 WHERE application_event_version = 2 AND aggregate_kind = 'thread'
                   AND stream_id = ?1 AND sequence > ?2
                 ORDER BY sequence LIMIT ?3",
            )?;
            let rows = statement.query_map(rusqlite::params![owned, after, limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
        })
        .await
        .map_err(|error| stream_failure(thread_id, &error.to_string()))?;
    let mut items = Vec::with_capacity(rows.len());
    for (sequence, event_id, event_type, occurred_at, payload, metadata) in rows {
        let payload: Value = serde_json::from_str(&payload)
            .map_err(|error| stream_failure(thread_id, &error.to_string()))?;
        let metadata: Value = serde_json::from_str(&metadata).unwrap_or(Value::Null);
        let mut event = Map::new();
        event.insert("id".to_owned(), Value::from(event_id));
        event.insert("threadId".to_owned(), Value::from(thread_id.to_owned()));
        for key in [
            "runId",
            "nodeId",
            "driver",
            "providerInstanceId",
            "rawEventId",
        ] {
            if let Some(value) = metadata.get(key) {
                event.insert(key.to_owned(), value.clone());
            }
        }
        event.insert("occurredAt".to_owned(), Value::from(occurred_at));
        event.insert("type".to_owned(), Value::from(event_type));
        event.insert("payload".to_owned(), payload);
        items.push((
            sequence,
            json!({ "kind": "event", "sequence": sequence, "event": Value::Object(event) }),
        ));
    }
    Ok(items)
}

/// Where a live stream is: its cursor, its pending items, the batch state and the bus that wakes it.
struct Live {
    ctx: Arc<ServerContext>,
    thread_id: String,
    cursor: i64,
    pending: std::collections::VecDeque<Value>,
    /// Whether the last read returned a full batch, so more events may follow without a wake.
    more: bool,
    /// Whether the replay of a requested `afterSequence` still owes the `synchronized` marker.
    replaying: bool,
    completion_marker: bool,
    wake: broadcast::Receiver<Value>,
}

/// What a subscription asks for: its thread, its resume cursor and the completion marker.
struct Request {
    thread_id: Option<String>,
    after_sequence: Option<i64>,
    completion_marker: bool,
}

/// What `input` asks the stream for.
fn subscription(input: &Value) -> Request {
    Request {
        thread_id: input
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        after_sequence: input
            .get("afterSequence")
            .and_then(Value::as_i64)
            .filter(|after| *after >= 0),
        completion_marker: input
            .get("requestCompletionMarker")
            .and_then(Value::as_bool)
            == Some(true),
    }
}

fn subscribe_thread(
    ctx: Arc<ServerContext>,
    request: Request,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send + 'static {
    let start = async move {
        let Some(thread_id) = request.thread_id else {
            return Err(stream_failure("", "the subscription has no threadId"));
        };
        // Commits happen under the dispatch lock, so the head and the replay agree.
        let (wake, head) = {
            let _dispatch = ctx.shell_bus.dispatch().await;
            let (_, wake, _) = ctx.shell_bus.subscribe(i64::MAX).await;
            let head = head_sequence(&ctx, &thread_id).await?;
            (wake, head)
        };
        // A cursor past the head can't be replayed, so it falls back to `snapshotThenLive`.
        let replay_from = request.after_sequence.filter(|after| *after <= head);
        let replaying = replay_from.is_some();
        let (cursor, pending) = if let Some(cursor) = replay_from {
            (cursor, std::collections::VecDeque::new())
        } else {
            let projection = load_projection(&ctx, &thread_id).await?;
            let mut pending = std::collections::VecDeque::new();
            pending.push_back(json!({
                "kind": "snapshot",
                "snapshotSequence": head,
                "projection": projection,
            }));
            if request.completion_marker {
                pending.push_back(json!({ "kind": "synchronized" }));
            }
            (head, pending)
        };
        Ok(Live {
            ctx,
            thread_id,
            cursor,
            pending,
            more: replaying,
            replaying,
            completion_marker: request.completion_marker,
            wake,
        })
    };
    futures_util::stream::once(start).flat_map(|started| match started {
        Err(failure) => {
            futures_util::stream::once(futures_util::future::ready(Err(failure))).boxed()
        }
        Ok(live) => futures_util::stream::unfold(Some(live), next_item).boxed(),
    })
}

/// Reads the next batch after the cursor; `true` when the batch was full, so more may follow.
async fn fill(live: &mut Live) -> Result<bool, RpcFailure> {
    let items = events_after(&live.ctx, &live.thread_id, live.cursor, EVENT_BATCH_LIMIT).await?;
    let full = i64::try_from(items.len()).is_ok_and(|len| len == EVENT_BATCH_LIMIT);
    for (sequence, item) in items {
        live.cursor = sequence;
        live.pending.push_back(item);
    }
    Ok(full)
}

/// The thread a shell delta names: a removal names it, an update carries it in its shell.
fn delta_thread_id(delta: &Value) -> Option<&str> {
    delta
        .get("threadId")
        .or_else(|| delta.get("thread").and_then(|thread| thread.get("id")))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// Whether a delta announces some other thread's commit, so this stream can skip its query.
fn names_another_thread(delta: &Value, thread_id: &str) -> bool {
    delta_thread_id(delta).is_some_and(|named| named != thread_id)
}

/// The next item of a live stream: a pending item, else the batch a bus delta or a full batch
/// leaves to read.
async fn next_item(state: Option<Live>) -> Option<(Result<Value, RpcFailure>, Option<Live>)> {
    let mut live = state?;
    loop {
        if let Some(item) = live.pending.pop_front() {
            return Some((Ok(item), Some(live)));
        }
        if !live.replaying && !live.more {
            match live.wake.recv().await {
                // A delta of another thread is none of this stream's business: keep waiting.
                Ok(delta) if names_another_thread(&delta, &live.thread_id) => continue,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
        match fill(&mut live).await {
            Ok(full) => {
                live.more = full;
                if !full && live.replaying {
                    live.replaying = false;
                    if live.completion_marker {
                        live.pending.push_back(json!({ "kind": "synchronized" }));
                    }
                }
            }
            Err(failure) => return Some((Err(failure), None)),
        }
    }
}

use futures_util::StreamExt as _;

/// Adds `orchestration.subscribeThread` to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let stream_ctx = Arc::clone(ctx);
    router.typed_stream(
        ORCHESTRATION_SUBSCRIBE_THREAD,
        move |_context, input: Value| {
            let request = subscription(&input);
            subscribe_thread(Arc::clone(&stream_ctx), request)
        },
    )
}

#[cfg(test)]
mod tests {
    // reason: these tests drive the stream handler against a fresh database.
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::panic_in_result_fn
    )]

    use std::time::Duration;

    use futures_util::StreamExt as _;
    use serde_json::{Value, json};

    use t3_rpc::server::ValueStream;

    use crate::handlers::{ServerContext, dispatch_command};
    use crate::test_support::test_context;

    use super::{
        EVENT_BATCH_LIMIT, ORCHESTRATION_SUBSCRIBE_THREAD, delta_thread_id, names_another_thread,
    };

    /// The stream a subscription of `payload` opens.
    fn stream(ctx: &std::sync::Arc<ServerContext>, payload: Value) -> ValueStream {
        let router = crate::handlers::rpc_router(ctx);
        crate::test_support::open_stream(&router, ORCHESTRATION_SUBSCRIBE_THREAD, payload)
    }

    /// A project the projection holds.
    async fn create_project(ctx: &std::sync::Arc<ServerContext>, project_id: &str) {
        let router = crate::handlers::rpc_router(ctx);
        crate::test_support::call(
            &router,
            crate::handlers::PROJECTS_MUTATE,
            json!({
                "type": "project.create",
                "commandId": format!("project-command-{project_id}"),
                "projectId": project_id,
                "title": "Project",
                "workspaceRoot": format!("/tmp/{project_id}"),
            }),
        )
        .await
        .expect("the project is created");
    }

    /// Commits one `thread.metadata.update` for `thread_id` and answers its sequence.
    async fn rename(ctx: &std::sync::Arc<ServerContext>, thread_id: &str, title: &str) -> i64 {
        let committed = dispatch_command(
            ctx,
            &json!({
                "type": "thread.metadata.update",
                "commandId": format!("command-{thread_id}-{title}"),
                "threadId": thread_id,
                "title": title,
            }),
        )
        .await
        .unwrap_or_else(|failure| panic!("case {thread_id} renames: {failure:?}"));
        committed["sequence"]
            .as_i64()
            .expect("the committed sequence")
    }

    /// Opens `thread_id` with one committed rename.
    async fn open_thread(ctx: &std::sync::Arc<ServerContext>, thread_id: &str, title: &str) -> i64 {
        dispatch_command(
            ctx,
            &json!({
                "type": "thread.create",
                "createdBy": "user",
                "creationSource": "web",
                "commandId": format!("create-{thread_id}"),
                "threadId": thread_id,
                "projectId": "project-1",
                "title": title,
                "modelSelection": { "instanceId": "codex" },
                "runtimeMode": "approval-required",
                "interactionMode": "default",
                "branch": null,
                "worktreePath": null,
            }),
        )
        .await
        .expect("the thread is created")["sequence"]
            .as_i64()
            .expect("the created sequence")
    }

    /// The next `count` items of `stream`, each within `SECONDS`.
    async fn collect(stream: &mut ValueStream, count: usize) -> Vec<Value> {
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let item = tokio::time::timeout(Duration::from_secs(20), stream.next())
                .await
                .expect("an item arrives in time")
                .expect("the stream stays open")
                .expect("the item is no failure");
            items.push(item);
        }
        items
    }

    #[test]
    fn a_delta_of_another_thread_is_the_only_reason_to_skip_a_query() {
        let updated = json!({
            "kind": "thread.updated", "sequence": 7, "location": "active",
            "thread": { "id": "thread-b" },
        });
        let removed = json!({ "kind": "thread.removed", "sequence": 8, "threadId": "thread-b" });
        let mine = json!({
            "kind": "thread.updated", "sequence": 9, "location": "active",
            "thread": { "id": "thread-a" },
        });
        assert_eq!(delta_thread_id(&updated), Some("thread-b"));
        assert_eq!(delta_thread_id(&removed), Some("thread-b"));
        assert!(
            names_another_thread(&updated, "thread-a"),
            "case another thread"
        );
        assert!(
            names_another_thread(&removed, "thread-a"),
            "case another thread"
        );
        assert!(
            !names_another_thread(&mine, "thread-a"),
            "case this thread's own delta still queries"
        );
        let unnamed =
            json!({ "kind": "project.updated", "sequence": 10, "project": { "id": "project-1" } });
        assert!(
            !names_another_thread(&unnamed, "thread-a"),
            "case a delta that names no thread still queries"
        );
    }

    #[tokio::test]
    async fn an_after_sequence_replays_only_the_later_events_without_a_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        let head = open_thread(&ctx, "thread-a", "First").await;
        let renamed = rename(&ctx, "thread-a", "Renamed").await;
        assert!(
            renamed > head,
            "case the rename advances: {renamed} > {head}"
        );

        let replay = collect(
            &mut stream(
                &ctx,
                json!({
                    "threadId": "thread-a",
                    "afterSequence": head,
                    "requestCompletionMarker": true,
                }),
            ),
            2,
        )
        .await;
        assert!(
            replay.iter().all(|item| item["kind"] != "snapshot"),
            "case a replayable cursor answers no snapshot: {replay:?}"
        );
        assert_eq!(
            replay[0]["kind"], "event",
            "case the first replayed item is the event: {replay:?}"
        );
        assert_eq!(
            replay[0]["sequence"], renamed,
            "case the replayed event is the rename: {replay:?}"
        );
        assert_eq!(
            replay[1]["kind"], "synchronized",
            "case the completion marker follows the replay: {replay:?}"
        );

        // A cursor past the head is unreplayable, so the contract answers a snapshot instead.
        let snapshot = stream(
            &ctx,
            json!({ "threadId": "thread-a", "afterSequence": renamed + 5 }),
        )
        .next()
        .await
        .expect("an item")
        .expect("no failure");
        assert_eq!(
            snapshot["kind"], "snapshot",
            "case a cursor past the head falls back: {snapshot}"
        );
        assert_eq!(
            snapshot["snapshotSequence"], renamed,
            "case the snapshot is at the head: {snapshot}"
        );
    }

    #[tokio::test]
    async fn a_commit_on_another_thread_never_answers_this_subscription() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        open_thread(&ctx, "thread-a", "A").await;
        open_thread(&ctx, "thread-b", "B").await;
        let mut live = stream(&ctx, json!({ "threadId": "thread-a" }));
        let snapshot = collect(&mut live, 1).await;
        assert_eq!(
            snapshot[0]["kind"], "snapshot",
            "case the stream opens: {snapshot:?}"
        );

        rename(&ctx, "thread-b", "B renamed").await;
        let own = rename(&ctx, "thread-a", "A renamed").await;
        let items = collect(&mut live, 1).await;
        assert_eq!(
            items[0]["kind"], "event",
            "case this thread's commit is the next item: {items:?}"
        );
        assert_eq!(
            items[0]["sequence"], own,
            "case the next item is this thread's event: {items:?}"
        );
        assert_eq!(
            items[0]["event"]["threadId"], "thread-a",
            "case the item names this thread: {items:?}"
        );
    }

    #[tokio::test]
    async fn a_backlog_larger_than_one_batch_arrives_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        let head = open_thread(&ctx, "thread-a", "First").await;
        let mut committed = Vec::new();
        let total = EVENT_BATCH_LIMIT + 10;
        for index in 0..total {
            committed.push(rename(&ctx, "thread-a", &format!("Rename {index}")).await);
        }
        assert!(committed.len() > usize::try_from(EVENT_BATCH_LIMIT).expect("a batch limit fits"));
        let items = collect(
            &mut stream(
                &ctx,
                json!({ "threadId": "thread-a", "afterSequence": head }),
            ),
            committed.len(),
        )
        .await;
        assert!(
            items.iter().all(|item| item["kind"] == "event"),
            "case a replay answers no snapshot: {:?}",
            items.first()
        );
        let sequences: Vec<i64> = items
            .iter()
            .map(|item| item["sequence"].as_i64().expect("a sequence"))
            .collect();
        assert!(
            sequences.windows(2).all(|pair| pair[0] < pair[1]),
            "case the backlog arrives in sequence order"
        );
        assert_eq!(
            sequences, committed,
            "case every backlog event arrives exactly once"
        );
    }
}
