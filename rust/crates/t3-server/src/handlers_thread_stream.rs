//! `orchestration.subscribeThread`: the thread view's live stream. It answers a full `snapshot`
//! at the thread's head sequence, a `synchronized` marker when asked, then every domain event
//! the thread commits after that, as `event` items rebuilt from `orchestration_events` the way
//! `OrchestrationEventStore.rowToV2StoredEvent` does. A shell-bus delta wakes the stream; this
//! port never sends bounded snapshots, so a client's `accept*` flags are ignored.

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

/// The thread's domain events after `after`, as `{ kind: "event", sequence, event }` items.
async fn events_after(
    ctx: &ServerContext,
    thread_id: &str,
    after: i64,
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
                 ORDER BY sequence",
            )?;
            let rows = statement.query_map(rusqlite::params![owned, after], |row| {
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

/// Where a live stream is: its cursor, its pending items and the bus that wakes it.
struct Live {
    ctx: Arc<ServerContext>,
    thread_id: String,
    cursor: i64,
    pending: std::collections::VecDeque<Value>,
    wake: broadcast::Receiver<Value>,
}

/// What a subscription asks for: its thread, and whether it wants the `synchronized` marker.
fn subscription(input: &Value) -> (Option<String>, bool) {
    let thread_id = input
        .get("threadId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let completion_marker = input
        .get("requestCompletionMarker")
        .and_then(Value::as_bool)
        == Some(true);
    (thread_id, completion_marker)
}

fn subscribe_thread(
    ctx: Arc<ServerContext>,
    thread_id: Option<String>,
    completion_marker: bool,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send + 'static {
    let start = async move {
        let Some(thread_id) = thread_id else {
            return Err(stream_failure("", "the subscription has no threadId"));
        };
        // Commits happen under the dispatch lock, so the head and the projection agree.
        let (wake, head, projection) = {
            let _dispatch = ctx.shell_bus.dispatch().await;
            let (_, wake, _) = ctx.shell_bus.subscribe(i64::MAX).await;
            let head = head_sequence(&ctx, &thread_id).await?;
            let projection = load_projection(&ctx, &thread_id).await?;
            (wake, head, projection)
        };
        let mut pending = std::collections::VecDeque::new();
        pending.push_back(json!({
            "kind": "snapshot",
            "snapshotSequence": head,
            "projection": projection,
        }));
        if completion_marker {
            pending.push_back(json!({ "kind": "synchronized" }));
        }
        Ok(Live {
            ctx,
            thread_id,
            cursor: head,
            pending,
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

/// The next item of a live stream: a pending item, else the events a bus delta announces.
async fn next_item(state: Option<Live>) -> Option<(Result<Value, RpcFailure>, Option<Live>)> {
    let mut live = state?;
    loop {
        if let Some(item) = live.pending.pop_front() {
            return Some((Ok(item), Some(live)));
        }
        match live.wake.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return None,
        }
        match events_after(&live.ctx, &live.thread_id, live.cursor).await {
            Ok(items) => {
                for (sequence, item) in items {
                    live.cursor = sequence;
                    live.pending.push_back(item);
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
            let (thread_id, completion_marker) = subscription(&input);
            subscribe_thread(Arc::clone(&stream_ctx), thread_id, completion_marker)
        },
    )
}
