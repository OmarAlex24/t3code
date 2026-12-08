//! `terminal.*` RPCs over the `t3-pty` session manager (lane F3-02).

use std::pin::Pin;
use std::sync::Arc;

use futures_util::{Stream, StreamExt as _, stream};
use serde_json::{Value, json};
use t3_pty::manager::{ManagerError, Session, TerminalManager};
use t3_pty::protocol::{
    TerminalAttachInput, TerminalAttachStreamEvent, TerminalClearInput, TerminalCloseInput,
    TerminalEvent, TerminalObserveInput, TerminalOpenInput, TerminalResizeInput,
    TerminalWriteInput,
};
use t3_rpc::server::{RpcFailure, RpcRouter};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::handlers::ServerContext;

/// What a `terminal.attach` or `terminal.observe` handler yields.
type TerminalStream =
    Pin<Box<dyn Stream<Item = Result<TerminalAttachStreamEvent, RpcFailure>> + Send>>;

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let open_context = Arc::clone(ctx);
    let attach_context = Arc::clone(ctx);
    let observe_context = Arc::clone(ctx);
    let write_context = Arc::clone(ctx);
    let resize_context = Arc::clone(ctx);
    let clear_context = Arc::clone(ctx);
    let close_context = Arc::clone(ctx);
    router
        .typed_unary(
            "terminal.open",
            move |_context, payload: TerminalOpenInput| {
                let ctx = Arc::clone(&open_context);
                async move {
                    // Opening spawns a shell, which blocks, so it runs off the async workers.
                    tokio::task::spawn_blocking(move || ctx.terminals.open(&payload))
                        .await
                        .map_err(|error| blocking_failure(&error))?
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        .typed_stream(
            "terminal.attach",
            move |_context, payload: TerminalAttachInput| {
                let supports = payload.supports_snapshot_sequence_state.unwrap_or(false);
                let max_history_bytes = payload.max_history_bytes;
                terminal_stream(
                    Arc::clone(&attach_context),
                    move |manager| manager.attach(&payload),
                    supports,
                    max_history_bytes,
                )
            },
        )
        .typed_stream(
            "terminal.observe",
            move |_context, payload: TerminalObserveInput| {
                let supports = payload.supports_snapshot_sequence_state.unwrap_or(false);
                terminal_stream(
                    Arc::clone(&observe_context),
                    move |manager| manager.observe(&payload.thread_id, &payload.terminal_id),
                    supports,
                    None,
                )
            },
        )
        .typed_unary(
            "terminal.write",
            move |_context, payload: TerminalWriteInput| {
                let ctx = Arc::clone(&write_context);
                async move {
                    // A write of a full PTY buffer blocks, so it runs off the async workers.
                    tokio::task::spawn_blocking(move || ctx.terminals.write(&payload))
                        .await
                        .map_err(|error| blocking_failure(&error))?
                        .map(|()| Value::Null)
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        // Keystrokes arrive as one write each; run them in order or a busy server swaps them.
        .ordered("terminal.write")
        .typed_unary(
            "terminal.resize",
            move |_context, payload: TerminalResizeInput| {
                let ctx = Arc::clone(&resize_context);
                async move {
                    tokio::task::spawn_blocking(move || ctx.terminals.resize(&payload))
                        .await
                        .map_err(|error| blocking_failure(&error))?
                        .map(|()| Value::Null)
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        .typed_unary(
            "terminal.clear",
            move |_context, payload: TerminalClearInput| {
                let ctx = Arc::clone(&clear_context);
                async move {
                    tokio::task::spawn_blocking(move || ctx.terminals.clear(&payload))
                        .await
                        .map_err(|error| blocking_failure(&error))?
                        .map(|()| Value::Null)
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        .typed_unary(
            "terminal.close",
            move |_context, payload: TerminalCloseInput| {
                let ctx = Arc::clone(&close_context);
                async move {
                    // Closing waits out the shell's SIGHUP grace, so it runs off the async workers.
                    tokio::task::spawn_blocking(move || ctx.terminals.close(&payload))
                        .await
                        .map_err(|error| blocking_failure(&error))?;
                    Ok::<Value, RpcFailure>(Value::Null)
                }
            },
        )
}

/// A blocking task that could not run is a defect the transport reports.
fn blocking_failure(error: &tokio::task::JoinError) -> RpcFailure {
    RpcFailure::Die(Value::String(error.to_string()))
}

/// A stream that only carries `failure`.
fn failure_stream(failure: RpcFailure) -> TerminalStream {
    Box::pin(stream::once(async move { Err(failure) }))
}

/// A stream that resolves its session first and then follows it, like `attachOutputStream`.
fn terminal_stream<Resolve>(
    ctx: Arc<ServerContext>,
    resolve: Resolve,
    supports_snapshot_sequence_state: bool,
    max_history_bytes: Option<u64>,
) -> TerminalStream
where
    Resolve: Fn(&TerminalManager) -> Result<Arc<Session>, ManagerError> + Send + 'static,
{
    Box::pin(
        stream::once(async move {
            // Resolving can open a session, so it runs off the async workers.
            tokio::task::spawn_blocking(move || resolve(&ctx.terminals)).await
        })
        .flat_map(move |resolved| match resolved {
            Ok(Ok(session)) => session_stream(
                &session,
                supports_snapshot_sequence_state,
                max_history_bytes,
            ),
            Ok(Err(error)) => failure_stream(terminal_failure(&error)),
            Err(error) => failure_stream(blocking_failure(&error)),
        }),
    )
}

/// The snapshot of `session` followed by its events until it closes.
fn session_stream(
    session: &Arc<Session>,
    supports_snapshot_sequence_state: bool,
    max_history_bytes: Option<u64>,
) -> TerminalStream {
    // The receiver registers before the snapshot is read, so no event is lost between them.
    session_stream_from(
        session.subscribe(),
        session,
        supports_snapshot_sequence_state,
        max_history_bytes,
    )
}

/// The stream of `session` for a receiver already registered with it.
fn session_stream_from(
    receiver: broadcast::Receiver<TerminalEvent>,
    session: &Arc<Session>,
    supports_snapshot_sequence_state: bool,
    max_history_bytes: Option<u64>,
) -> TerminalStream {
    let opening = session.snapshot_with_limit(supports_snapshot_sequence_state, max_history_bytes);
    let floor = opening.sequence;
    let opening = stream::once(async move {
        Ok::<TerminalAttachStreamEvent, RpcFailure>(TerminalAttachStreamEvent::Snapshot(opening))
    });
    let session = Arc::clone(session);
    let following = stream::unfold(Some((receiver, floor)), move |state| {
        let session = Arc::clone(&session);
        async move {
            let (mut receiver, mut floor) = state?;
            loop {
                match receiver.recv().await {
                    Ok(event) => {
                        // A fanout can finish after a snapshot that already carries the event.
                        let resets = matches!(
                            event,
                            TerminalEvent::Started { .. }
                                | TerminalEvent::Restarted { .. }
                                | TerminalEvent::Error { .. }
                                | TerminalEvent::Closed { .. }
                        );
                        if resets {
                            floor = None;
                        } else if let (Some(floor), Some(sequence)) =
                            (floor, event.target().sequence)
                            && sequence <= floor
                        {
                            continue;
                        }
                        let closed = matches!(event, TerminalEvent::Closed { .. });
                        // The client must see the close and then the end of the stream.
                        let next = if closed {
                            None
                        } else {
                            Some((receiver, floor))
                        };
                        return Some((Ok(event.to_attach_event()), next));
                    }
                    // A reader that fell behind is resynchronised from a fresh snapshot.
                    Err(RecvError::Lagged(_)) => {
                        let snapshot = session.snapshot_with_limit(
                            supports_snapshot_sequence_state,
                            max_history_bytes,
                        );
                        floor = snapshot.sequence;
                        return Some((
                            Ok(TerminalAttachStreamEvent::Snapshot(snapshot)),
                            Some((receiver, floor)),
                        ));
                    }
                    Err(RecvError::Closed) => return None,
                }
            }
        }
    });
    Box::pin(opening.chain(following))
}

/// The `terminal.attach` failure the wire carries, `_tag` included.
fn terminal_failure(error: &ManagerError) -> RpcFailure {
    match error {
        ManagerError::CwdNotFound { cwd } => RpcFailure::Fail(json!({
            "_tag": "TerminalCwdNotFoundError",
            "cwd": cwd,
        })),
        ManagerError::CwdNotDirectory { cwd } => RpcFailure::Fail(json!({
            "_tag": "TerminalCwdNotDirectoryError",
            "cwd": cwd,
        })),
        ManagerError::SessionLookup {
            thread_id,
            terminal_id,
        } => RpcFailure::Fail(json!({
            "_tag": "TerminalSessionLookupError",
            "threadId": thread_id,
            "terminalId": terminal_id,
        })),
        ManagerError::NotRunning {
            thread_id,
            terminal_id,
        } => RpcFailure::Fail(json!({
            "_tag": "TerminalNotRunningError",
            "threadId": thread_id,
            "terminalId": terminal_id,
        })),
        ManagerError::ProcessChanged => {
            RpcFailure::Fail(json!({ "_tag": "TerminalProcessChangedError" }))
        }
        ManagerError::Write {
            thread_id,
            terminal_id,
            terminal_pid,
            cause,
        } => RpcFailure::Fail(json!({
            "_tag": "TerminalWriteError",
            "threadId": thread_id,
            "terminalId": terminal_id,
            "terminalPid": terminal_pid,
            "cause": cause,
        })),
        ManagerError::Resize {
            thread_id,
            terminal_id,
            terminal_pid,
            cols,
            rows,
            cause,
        } => RpcFailure::Fail(json!({
            "_tag": "TerminalResizeError",
            "threadId": thread_id,
            "terminalId": terminal_id,
            "terminalPid": terminal_pid,
            "cols": cols,
            "rows": rows,
            "cause": cause,
        })),
        ManagerError::Spawn { .. } | ManagerError::Protocol(_) => {
            RpcFailure::Die(json!(error.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::handlers::rpc_router;
    use crate::test_support::{call, open_stream, test_context};
    use t3_pty::protocol::retain_terminal_snapshot_history;

    /// The seven tags this module registers.
    const METHODS: [&str; 7] = [
        "terminal.open",
        "terminal.attach",
        "terminal.observe",
        "terminal.write",
        "terminal.resize",
        "terminal.clear",
        "terminal.close",
    ];

    #[tokio::test]
    async fn an_observe_stream_ends_after_the_close_it_is_told_about() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let workspace = tempfile::tempdir().expect("a workspace");
        let router = rpc_router(&test_context(dir.path()));
        assert_eq!(
            call(
                &router,
                "terminal.open",
                json!({
                    "threadId": "thread-ended",
                    "terminalId": "term-1",
                    "cwd": workspace.path().display().to_string(),
                })
            )
            .await
            .map(|value| value["status"].clone()),
            Ok(json!("running")),
            "case the terminal opens"
        );
        let mut stream = open_stream(
            &router,
            "terminal.observe",
            json!({ "threadId": "thread-ended", "terminalId": "term-1" }),
        );
        assert_eq!(
            next(&mut stream).await["type"],
            "snapshot",
            "case the opening snapshot"
        );
        call(
            &router,
            "terminal.close",
            json!({ "threadId": "thread-ended", "terminalId": "term-1" }),
        )
        .await
        .expect("a close");
        // Killing the shell publishes its exit first, so the close follows it.
        let mut closed = None;
        for _ in 0..8 {
            let event = next(&mut stream).await;
            if event["type"] == "closed" {
                closed = Some(event);
                break;
            }
        }
        assert!(
            closed.is_some(),
            "case the close reaches the stream, got {closed:?}"
        );
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("the stream ends");
        assert!(ended.is_none(), "case the stream ends after the close");
    }

    /// Opens a terminal for `thread_id`, lets its shell exit, and returns its whole history.
    async fn settled_history(
        ctx: &Arc<ServerContext>,
        router: &RpcRouter,
        thread_id: &str,
        cwd: &str,
    ) -> String {
        let opened = call(
            router,
            "terminal.open",
            json!({
                "threadId": thread_id,
                "terminalId": "term-1",
                "cwd": cwd,
            }),
        )
        .await
        .expect("an open");
        let again = call(
            router,
            "terminal.open",
            json!({
                "threadId": thread_id,
                "terminalId": "term-1",
                "cwd": cwd,
            }),
        )
        .await
        .expect("the same open");
        assert_eq!(
            again["pid"], opened["pid"],
            "case an unchanged open keeps the shell"
        );
        call(
            router,
            "terminal.write",
            json!({
                "threadId": thread_id,
                "terminalId": "term-1",
                "data": "exit\r",
            }),
        )
        .await
        .expect("the write lands");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        while ctx
            .terminals
            .observe(thread_id, "term-1")
            .expect("the session is open")
            .pid()
            .is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(
                tokio::time::Instant::now() < deadline,
                "the shell never exited"
            );
        }
        ctx.terminals
            .observe(thread_id, "term-1")
            .expect("the session is open")
            .history()
    }

    #[tokio::test]
    async fn an_attach_stream_keeps_only_the_history_its_budget_allows() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let workspace = tempfile::tempdir().expect("a workspace");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let cwd = workspace.path().display().to_string();
        let full = settled_history(&ctx, &router, "thread-budget", &cwd).await;
        let session = ctx
            .terminals
            .observe("thread-budget", "term-1")
            .expect("the session is open");
        assert_eq!(
            session.snapshot_with_limit(false, None).history,
            full,
            "case no budget keeps the whole history"
        );
        let mut stream = open_stream(
            &router,
            "terminal.attach",
            json!({
                "threadId": "thread-budget",
                "terminalId": "term-1",
                "maxHistoryBytes": 9,
            }),
        );
        let snapshot = next(&mut stream).await;
        let history = snapshot["snapshot"]["history"].as_str().expect("a history");
        let retained = retain_terminal_snapshot_history(&full, 9);
        assert!(
            full.len() > history.len(),
            "case the budget cuts the history, got {history:?} of {full:?}"
        );
        assert_eq!(history, retained.history, "case the retained tail");
        assert!(
            snapshot["snapshot"].get("historySequenceState").is_none(),
            "case a client without sequence state is not told of the cut"
        );
        let mut replay = open_stream(
            &router,
            "terminal.attach",
            json!({
                "threadId": "thread-budget",
                "terminalId": "term-1",
                "supportsSnapshotSequenceState": true,
                "maxHistoryBytes": 9,
            }),
        );
        let replayed = next(&mut replay).await;
        assert_eq!(
            replayed["snapshot"]["history"].as_str(),
            Some(retained.history.as_str()),
            "case a replaying client keeps the same tail"
        );
    }

    #[tokio::test]
    async fn an_event_the_opening_snapshot_already_carries_is_not_sent_again() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let workspace = tempfile::tempdir().expect("a workspace");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        assert_eq!(
            call(
                &router,
                "terminal.open",
                json!({
                    "threadId": "thread-floor",
                    "terminalId": "term-1",
                    "cwd": workspace.path().display().to_string(),
                })
            )
            .await
            .expect("an open")["status"],
            "running",
            "case the terminal opens"
        );
        let session = ctx
            .terminals
            .observe("thread-floor", "term-1")
            .expect("the session is open");
        // The receiver registers first, so the clear is buffered and already inside the snapshot.
        let receiver = session.subscribe();
        ctx.terminals
            .clear(
                &serde_json::from_value(json!({
                    "threadId": "thread-floor",
                    "terminalId": "term-1",
                }))
                .expect("a clear payload"),
            )
            .expect("the clear lands");
        let mut stream: Pin<Box<dyn Stream<Item = Result<Value, RpcFailure>> + Send>> = Box::pin(
            session_stream_from(receiver, &session, false, None).map(|item| {
                item.and_then(|event| {
                    serde_json::to_value(event)
                        .map_err(|error| RpcFailure::Die(Value::String(error.to_string())))
                })
            }),
        );
        let opening = next(&mut stream).await;
        let floor = opening["snapshot"]["sequence"]
            .as_u64()
            .expect("a snapshot sequence");
        // A later event is past the floor and still reaches the client.
        call(
            &router,
            "terminal.write",
            json!({
                "threadId": "thread-floor",
                "terminalId": "term-1",
                "data": "echo T3_FLOOR_MARKER\r",
            }),
        )
        .await
        .expect("the write lands");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut output = String::new();
        let mut seen = 0usize;
        while tokio::time::Instant::now() < deadline {
            let event = next(&mut stream).await;
            seen += 1;
            assert_ne!(
                event["type"], "cleared",
                "case the event the snapshot already carries is dropped, got {event}"
            );
            assert!(
                event["sequence"]
                    .as_u64()
                    .is_some_and(|sequence| sequence > floor),
                "case the stream stays past the floor, got {event}"
            );
            if event["type"] == "output" {
                output.push_str(event["data"].as_str().expect("output data"));
            }
            if output.contains("T3_FLOOR_MARKER") {
                break;
            }
        }
        assert!(
            output.contains("T3_FLOOR_MARKER"),
            "case the later output arrives, got {output}"
        );
        assert!(seen > 0, "case the stream delivered events past the floor");
    }

    #[tokio::test]
    async fn the_seven_terminal_methods_are_registered() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let router = rpc_router(&test_context(dir.path()));
        for method in METHODS {
            assert!(
                router.methods().contains(&method),
                "case the registered tags, missing {method}"
            );
        }
    }

    #[tokio::test]
    async fn an_open_of_a_missing_folder_fails_with_its_tag() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let payload = json!({
            "threadId": "thread-1",
            "terminalId": "term-1",
            "cwd": "/definitely/not/here",
        });
        let failure = call(&router, "terminal.open", payload)
            .await
            .expect_err("a missing folder");
        let RpcFailure::Fail(value) = failure else {
            panic!("a typed failure, got {failure:?}");
        };
        assert_eq!(
            value["_tag"], "TerminalCwdNotFoundError",
            "case the cwd error tag"
        );
        assert_eq!(value["cwd"], "/definitely/not/here");
    }

    #[tokio::test]
    async fn an_open_answers_with_a_running_snapshot() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let workspace = tempfile::tempdir().expect("a workspace");
        let router = rpc_router(&test_context(dir.path()));
        let payload = json!({
            "threadId": "thread-1",
            "terminalId": "term-1",
            "cwd": workspace.path().display().to_string(),
        });
        let value = call(&router, "terminal.open", payload)
            .await
            .expect("an open snapshot");
        assert_eq!(value["status"], "running", "case the open snapshot status");
        assert_eq!(value["label"], "Terminal 1");
        assert_eq!(value["cols"], 120);
        assert_eq!(value["rows"], 30);
        assert_eq!(value["history"], "");
        assert_eq!(value["supportsConditionalWrites"], true);
        assert!(value["pid"].as_i64().is_some_and(|pid| pid > 0));
        // Optional keys the TS snapshot leaves undefined are absent, not null.
        assert!(value.get("historySequenceState").is_none());
        assert!(value.get("error").is_none());
        // The session belongs to the context, so closing it removes it again.
        assert_eq!(
            call(
                &router,
                "terminal.close",
                json!({ "threadId": "thread-1", "terminalId": "term-1" })
            )
            .await
            .expect("a close"),
            Value::Null
        );
    }

    #[tokio::test]
    async fn an_open_outside_the_grid_bounds_is_a_defect() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let payload = json!({
            "threadId": "thread-1",
            "terminalId": "term-1",
            "cwd": dir.path().display().to_string(),
            "cols": 0,
        });
        let failure = call(&router, "terminal.open", payload)
            .await
            .expect_err("an out-of-range grid");
        let RpcFailure::Die(reason) = failure else {
            panic!("a defect, got {failure:?}");
        };
        assert!(
            reason
                .as_str()
                .is_some_and(|text| text.contains("terminal.open")),
            "case the defect names the method, got {reason}"
        );
    }

    #[tokio::test]
    async fn a_follow_up_call_on_an_unknown_terminal_fails_or_ignores_it() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let failure = call(
            &router,
            "terminal.write",
            json!({
                "threadId": "thread-missing",
                "terminalId": "term-1",
                "data": "echo hi",
            }),
        )
        .await
        .expect_err("an unknown terminal");
        let RpcFailure::Fail(value) = failure else {
            panic!("a typed failure, got {failure:?}");
        };
        assert_eq!(value["_tag"], "TerminalSessionLookupError");
        // A resize of an unknown terminal is a no-op, like `Manager.ts`.
        assert_eq!(
            call(
                &router,
                "terminal.resize",
                json!({
                    "threadId": "thread-missing",
                    "terminalId": "term-1",
                    "cols": 80,
                    "rows": 24,
                })
            )
            .await,
            Ok(Value::Null)
        );
        let cleared = call(
            &router,
            "terminal.clear",
            json!({ "threadId": "thread-missing", "terminalId": "term-1" }),
        )
        .await
        .expect_err("an unknown terminal");
        let RpcFailure::Fail(value) = cleared else {
            panic!("a typed failure, got {cleared:?}");
        };
        assert_eq!(value["_tag"], "TerminalSessionLookupError");
        // Closing a thread that holds no terminal is a no-op.
        assert_eq!(
            call(
                &router,
                "terminal.close",
                json!({ "threadId": "thread-missing" })
            )
            .await,
            Ok(Value::Null)
        );
    }

    #[tokio::test]
    async fn an_observe_stream_reports_an_unknown_terminal() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let mut stream = open_stream(
            &router,
            "terminal.observe",
            json!({ "threadId": "thread-missing", "terminalId": "term-1" }),
        );
        let item = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("an answer")
            .expect("an item")
            .expect_err("an unknown terminal");
        let RpcFailure::Fail(value) = item else {
            panic!("a typed failure, got {item:?}");
        };
        assert_eq!(value["_tag"], "TerminalSessionLookupError");
    }

    #[tokio::test]
    async fn an_attach_stream_opens_its_session_and_carries_its_output() {
        let dir = tempfile::tempdir().expect("a tempdir");
        let workspace = tempfile::tempdir().expect("a workspace");
        let router = rpc_router(&test_context(dir.path()));
        let thread_id = "thread-attach";
        let mut stream = open_stream(
            &router,
            "terminal.attach",
            json!({
                "threadId": thread_id,
                "terminalId": "term-1",
                "cwd": workspace.path().display().to_string(),
            }),
        );
        let first = next(&mut stream).await;
        assert_eq!(first["type"], "snapshot", "case the attach snapshot");
        assert_eq!(first["snapshot"]["status"], "running");
        assert_eq!(first["snapshot"]["threadId"], thread_id);
        // An attach that cannot open one without a cwd fails the same way.
        assert!(
            open_stream(
                &router,
                "terminal.observe",
                json!({ "threadId": thread_id, "terminalId": "term-1" })
            )
            .next()
            .await
            .is_some()
        );
        let payload = json!({
            "threadId": thread_id,
            "terminalId": "term-1",
            "data": "echo T3_HANDLER_MARKER\r",
        });
        assert_eq!(
            call(&router, "terminal.write", payload).await,
            Ok(Value::Null)
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut output = String::new();
        while tokio::time::Instant::now() < deadline {
            let event = next(&mut stream).await;
            if event["type"] == "output" {
                output.push_str(event["data"].as_str().expect("output data"));
            }
            if output.contains("T3_HANDLER_MARKER") {
                break;
            }
        }
        assert!(
            output.contains("T3_HANDLER_MARKER"),
            "case the echoed output, got {output}"
        );
    }

    /// The next item of a stream within the test budget.
    async fn next(
        stream: &mut std::pin::Pin<
            Box<dyn futures_util::Stream<Item = Result<Value, RpcFailure>> + Send>,
        >,
    ) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(20), stream.next())
            .await
            .expect("an event arrives")
            .expect("an item")
            .expect("an item is a value")
    }
}
