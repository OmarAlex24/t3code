//! The ACP JSON-RPC 2.0 stdio transport against the mock agent fixture: request/response
//! correlation, ordered notifications, RPC errors, cancel, and the process-group teardown that
//! takes grandchildren with it.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use t3_provider::acp::{AcpConnection, AcpError, AcpIncoming, AcpSession};

fn mock_agent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_acp_agent.mjs")
}

fn spawn_agent() -> (
    AcpConnection,
    tokio::sync::mpsc::UnboundedReceiver<AcpIncoming>,
) {
    AcpConnection::spawn(
        "node",
        &[mock_agent().to_string_lossy().into_owned()],
        None,
        &[],
    )
    .expect("the mock agent spawns")
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

macro_rules! require_node {
    () => {
        if !node_available() {
            eprintln!("skipping: node is not on PATH");
            return;
        }
    };
}

/// Two concurrent requests correlate with their responses by id.
#[tokio::test]
async fn concurrent_requests_correlate_by_id() {
    require_node!();
    let (connection, _incoming) = spawn_agent();
    let (initialized, session) = tokio::join!(
        connection.request(
            "initialize",
            json!({ "protocolVersion": 1, "clientCapabilities": {} }),
        ),
        connection.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }),),
    );
    let initialized = initialized.expect("initialize answers");
    assert_eq!(
        initialized["protocolVersion"],
        json!(1),
        "initialize result"
    );
    let session = session.expect("session/new answers");
    assert_eq!(session["sessionId"], json!("s1"), "session/new result");
}

/// The session helpers drive `initialize` and `session/new` end to end.
#[tokio::test]
async fn session_helpers_initialize_and_create() {
    require_node!();
    let (connection, _incoming) = spawn_agent();
    let session = AcpSession::new(connection);
    let initialized = session.initialize().await.expect("initialize answers");
    assert_eq!(initialized["protocolVersion"], json!(1));
    let session_id = session
        .new_session(Path::new("/tmp"))
        .await
        .expect("session/new answers");
    assert_eq!(session_id, "s1", "the session id comes from the response");
}

/// A prompt delivers its `session/update` notifications in order before its response.
#[tokio::test]
async fn prompt_streams_notifications_then_ends() {
    require_node!();
    let (connection, mut incoming) = spawn_agent();
    let prompt = connection.request(
        "session/prompt",
        json!({ "sessionId": "s1", "prompt": [{ "type": "text", "text": "hello" }] }),
    );
    tokio::pin!(prompt);
    let mut chunks = Vec::new();
    let result = loop {
        tokio::select! {
            message = incoming.recv() => {
                match message {
                    Some(AcpIncoming::Notification { method, params }) => {
                        if method == "test/promptStarted" {
                            continue;
                        }
                        assert_eq!(method, "session/update", "only session/update arrives");
                        let text = params
                            .as_ref()
                            .and_then(|params| params.get("update"))
                            .and_then(|update| update.get("content"))
                            .and_then(|content| content.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or_else(|| panic!("the chunk carries text: {params:?}"))
                            .to_owned();
                        chunks.push(text);
                    }
                    Some(AcpIncoming::Request { .. }) => {
                        panic!("the mock agent sends no requests");
                    }
                    None => panic!("the stream closed before the prompt answered"),
                }
            }
            answered = &mut prompt => break answered.expect("the prompt answers"),
        }
    };
    assert_eq!(result["stopReason"], json!("end_turn"), "the prompt ends");
    assert_eq!(
        chunks,
        vec!["chunk one".to_owned(), "chunk two".to_owned()],
        "notifications arrive in order"
    );
}

/// `session/cancel` ends the pending prompt with `cancelled`.
#[tokio::test]
async fn cancel_ends_the_pending_prompt() {
    require_node!();
    let (connection, mut incoming) = spawn_agent();
    let mut prompt = connection.request(
        "session/prompt",
        json!({ "sessionId": "s1", "prompt": [{ "type": "text", "text": "hello" }] }),
    );
    // The mock acks the prompt as soon as it holds it; only then can the cancel race its
    // 150ms end-turn timer.
    await_until_notification(&mut incoming, &mut prompt, "test/promptStarted").await;
    connection
        .notify("session/cancel", json!({ "sessionId": "s1" }))
        .await
        .expect("the cancel notification writes");
    let result = prompt.await.expect("the cancelled prompt answers");
    assert_eq!(
        result["stopReason"],
        json!("cancelled"),
        "cancel ends the prompt"
    );
}

/// Drives `pending` until the agent sends a `method` notification; the pending request must not
/// answer in the meantime.
async fn await_until_notification<F>(
    incoming: &mut tokio::sync::mpsc::UnboundedReceiver<AcpIncoming>,
    pending: &mut F,
    method: &str,
) where
    F: Future<Output = Result<Value, AcpError>> + Unpin,
{
    loop {
        tokio::select! {
            message = incoming.recv() => {
                match message {
                    Some(AcpIncoming::Notification { method: seen, .. }) if seen == method => {
                        return;
                    }
                    Some(AcpIncoming::Notification { .. }) => {}
                    Some(AcpIncoming::Request { .. }) => panic!("the mock agent sends no requests"),
                    None => panic!("the stream closed before {method}"),
                }
            }
            result = &mut *pending => {
                panic!("the pending request answered before {method}: {result:?}")
            },
        }
    }
}

/// A JSON-RPC error object maps to `AcpError::Rpc`.
#[tokio::test]
async fn json_rpc_errors_map_to_rpc() {
    require_node!();
    let (connection, _incoming) = spawn_agent();
    let error = connection
        .request("test/error", json!({}))
        .await
        .expect_err("the mock agent answers an error");
    match error {
        AcpError::Rpc {
            code,
            message,
            data,
        } => {
            assert_eq!(code, -32000, "the error code carries over");
            assert_eq!(message, "mock failure", "the error message carries over");
            assert_eq!(data, None, "the mock error carries no data");
        }
        other => panic!("expected AcpError::Rpc, got {other:?}"),
    }
}

/// `shutdown()` kills the whole process group: the grandchild dies and pending requests fail
/// with `Closed`.
#[tokio::test]
async fn shutdown_kills_the_process_group() {
    require_node!();
    let (mut connection, mut incoming) = spawn_agent();
    let spawned = connection
        .request("test/spawnGrandchild", json!({}))
        .await
        .expect("the grandchild spawns");
    let pid = spawned["pid"]
        .as_i64()
        .unwrap_or_else(|| panic!("the response carries the pid: {spawned}"));
    let mut hanging = connection.request("test/hang", json!({}));
    // The mock acks the hang request, so the teardown definitely sees it as pending.
    await_until_notification(&mut incoming, &mut hanging, "test/hangAck").await;
    connection.shutdown().await;

    let error = hanging
        .await
        .expect_err("the pending request fails with Closed");
    assert!(
        matches!(error, AcpError::Closed),
        "the pending request fails with Closed: {error:?}"
    );

    // The grandchild shares the agent's process group, so killpg takes it too; a killed child
    // can linger as a zombie for a moment, so poll until the pid is gone.
    let pid = i32::try_from(pid).expect("the pid fits an i32");
    let mut gone = false;
    for _ in 0..100 {
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "the grandchild {pid} outlived the shutdown");
}

/// A request issued after the agent closed its stdout fails with `Closed` instead of hanging.
#[tokio::test]
async fn a_request_after_stdout_eof_fails_closed() {
    // The agent closes fd 1 but keeps stdin open, so the reader sees EOF while the process lives.
    let (mut connection, _incoming) = AcpConnection::spawn(
        "sh",
        &["-c".to_owned(), "exec 1>&-; sleep 5".to_owned()],
        None,
        &[],
    )
    .expect("the agent spawns");
    // Give the reader time to reach the EOF drain before the request is issued.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let pending = connection.request("test/after-eof", json!({}));
    let error = tokio::time::timeout(Duration::from_secs(2), pending)
        .await
        .expect("the request resolves instead of hanging")
        .expect_err("the closed connection fails the request");
    assert!(
        matches!(error, AcpError::Closed),
        "case the request after EOF: {error:?}"
    );
    connection.shutdown().await;
}

/// An invalid UTF-8 line neither ends the reader nor the connection: the next valid answer wins.
#[tokio::test]
async fn invalid_utf8_does_not_end_the_reader() {
    let script = "printf 'bad\\xff\\n'; \
                  read -r request; \
                  printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}'";
    let (mut connection, _incoming) =
        AcpConnection::spawn("sh", &["-c".to_owned(), script.to_owned()], None, &[])
            .expect("the agent spawns");
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        connection.request("test/x", json!({})),
    )
    .await
    .expect("the request answers despite the invalid line")
    .expect("the response arrives");
    assert_eq!(
        result,
        json!({ "ok": true }),
        "case the response after invalid UTF-8"
    );
    connection.shutdown().await;
}

/// After `shutdown` the connection owns no pid, so dropping it signals nothing.
#[tokio::test]
async fn shutdown_clears_the_pid_so_drop_signals_nothing() {
    require_node!();
    let (mut connection, _incoming) = spawn_agent();
    let pid = connection.pid().expect("the spawned agent has a pid");
    connection.shutdown().await;
    assert_eq!(connection.pid(), None, "case the pid after shutdown");
    drop(connection);
    assert!(
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(pid).expect("pid")),
            None
        )
        .is_err(),
        "case the reaped pid {pid} is gone"
    );
}
