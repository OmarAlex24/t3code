//! `terminal.*` RPCs over the `t3-pty` session manager (lane F3-02).

use std::pin::Pin;
use std::sync::Arc;

use futures_util::{Stream, StreamExt as _, stream};
use serde_json::{Value, json};
use t3_pty::manager::{ManagerError, Session, TerminalManager};
use t3_pty::protocol::{
    TerminalAttachInput, TerminalAttachStreamEvent, TerminalClearInput, TerminalCloseInput,
    TerminalObserveInput, TerminalOpenInput, TerminalResizeInput, TerminalWriteInput,
};
use t3_rpc::server::{RpcFailure, RpcRouter};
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
                    ctx.terminals
                        .open(&payload)
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        .typed_stream(
            "terminal.attach",
            move |_context, payload: TerminalAttachInput| {
                terminal_stream(Arc::clone(&attach_context), move |manager| {
                    manager.attach(&payload)
                })
            },
        )
        .typed_stream(
            "terminal.observe",
            move |_context, payload: TerminalObserveInput| {
                terminal_stream(Arc::clone(&observe_context), move |manager| {
                    manager.observe(&payload.thread_id, &payload.terminal_id)
                })
            },
        )
        .typed_unary(
            "terminal.write",
            move |_context, payload: TerminalWriteInput| {
                let ctx = Arc::clone(&write_context);
                async move {
                    ctx.terminals
                        .write(&payload)
                        .map(|()| Value::Null)
                        .map_err(|error| terminal_failure(&error))
                }
            },
        )
        .typed_unary(
            "terminal.resize",
            move |_context, payload: TerminalResizeInput| {
                let ctx = Arc::clone(&resize_context);
                async move {
                    ctx.terminals
                        .resize(&payload)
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
                    ctx.terminals
                        .clear(&payload)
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
                        .map_err(|error| RpcFailure::Die(Value::String(error.to_string())))?;
                    Ok::<Value, RpcFailure>(Value::Null)
                }
            },
        )
}

/// A stream that resolves its session first and then follows it, like `attachOutputStream`.
fn terminal_stream<Resolve>(ctx: Arc<ServerContext>, resolve: Resolve) -> TerminalStream
where
    Resolve: Fn(&TerminalManager) -> Result<Arc<Session>, ManagerError> + Send + 'static,
{
    Box::pin(
        stream::once(async move { resolve(&ctx.terminals) }).flat_map(|resolved| match resolved {
            Ok(session) => session_stream(&session),
            Err(error) => {
                let failure = terminal_failure(&error);
                Box::pin(stream::once(async move { Err(failure) })) as TerminalStream
            }
        }),
    )
}

/// The snapshot of `session` followed by its events until it closes.
fn session_stream(session: &Arc<Session>) -> TerminalStream {
    // The receiver registers before the snapshot is read, so no event is lost between them.
    let receiver = session.subscribe();
    let opening_session = Arc::clone(session);
    let opening = stream::once(async move {
        Ok::<TerminalAttachStreamEvent, RpcFailure>(TerminalAttachStreamEvent::Snapshot(
            opening_session.snapshot(false),
        ))
    });
    let snapshot_session = Arc::clone(session);
    let following = stream::unfold(receiver, move |mut receiver| {
        let snapshot_session = Arc::clone(&snapshot_session);
        async move {
            match receiver.recv().await {
                Ok(event) => Some((Ok(event.to_attach_event()), receiver)),
                // A reader that fell behind is resynchronised from a fresh snapshot.
                Err(RecvError::Lagged(_)) => Some((
                    Ok(TerminalAttachStreamEvent::Snapshot(
                        snapshot_session.snapshot(false),
                    )),
                    receiver,
                )),
                Err(RecvError::Closed) => None,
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
    use futures_util::StreamExt as _;
    use serde_json::{Value, json};

    use super::*;
    use crate::handlers::rpc_router;
    use crate::test_support::{call, open_stream, test_context};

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
