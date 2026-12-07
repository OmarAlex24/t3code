//! The client's Effect RPC behaviour against a scripted in-memory server: chunk acknowledgement
//! (the server's backpressure), interrupt on drop, failure causes and connection loss.

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use t3_client_runtime::ClientError;
use t3_client_runtime::rpc::RpcConnection;
use t3_rpc::codec::{Message, RequestId, decode_from_client, encode_message};
use tokio::io::DuplexStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, protocol::Role};

type ServerSocket = WebSocketStream<DuplexStream>;

async fn pair() -> (RpcConnection, ServerSocket) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    (RpcConnection::from_socket(client), server)
}

/// The next RPC message the client sent, skipping keepalive pings.
async fn receive(server: &mut ServerSocket) -> Message {
    loop {
        let frame = server.next().await.expect("a frame").expect("a good frame");
        let tungstenite::Message::Text(text) = frame else {
            continue;
        };
        let mut messages = decode_from_client(text.as_str()).expect("a client message");
        let message = messages.remove(0);
        if message != Message::Ping {
            return message;
        }
    }
}

async fn send(server: &mut ServerSocket, message: &Message) {
    let text = encode_message(message).expect("encodes");
    server
        .send(tungstenite::Message::Text(text.into()))
        .await
        .expect("sent");
}

fn request_of(message: Message) -> (RequestId, String, Value) {
    match message {
        Message::Request {
            id, tag, payload, ..
        } => (id, tag, payload),
        other => panic!("expected a request, got {other:?}"),
    }
}

#[tokio::test]
async fn a_stream_acknowledges_each_chunk_when_its_last_value_is_taken() {
    let (connection, mut server) = pair().await;
    let mut stream = connection
        .stream("test.stream", json!({ "a": 1 }))
        .expect("a stream");
    let (id, tag, payload) = request_of(receive(&mut server).await);
    assert_eq!(tag, "test.stream");
    assert_eq!(payload, json!({ "a": 1 }));

    send(&mut server, &Message::chunk(id.clone(), vec![json!(1)])).await;
    assert_eq!(stream.next().await.expect("a value").expect("ok"), json!(1));
    assert_eq!(
        receive(&mut server).await,
        Message::Ack {
            request_id: id.clone()
        },
        "taking the chunk's only value acknowledges it"
    );

    send(
        &mut server,
        &Message::chunk(id.clone(), vec![json!(2), json!(3)]),
    )
    .await;
    send(&mut server, &Message::exit_success(id.clone(), Value::Null)).await;
    assert_eq!(stream.next().await.expect("a value").expect("ok"), json!(2));
    assert_eq!(stream.next().await.expect("a value").expect("ok"), json!(3));
    assert!(stream.next().await.is_none(), "the exit ends the stream");
    assert_eq!(
        receive(&mut server).await,
        Message::Ack {
            request_id: id.clone()
        },
        "one Ack for the two-value chunk"
    );
    assert_eq!(connection.pending_count(), 0);

    // The next message after the single Ack is the next request: no second Ack was sent.
    let unary = tokio::spawn({
        let connection = connection.clone();
        async move { connection.call("test.after", json!(null)).await }
    });
    let (after_id, tag, _) = request_of(receive(&mut server).await);
    assert_eq!(tag, "test.after");
    send(&mut server, &Message::exit_success(after_id, json!("done"))).await;
    assert_eq!(unary.await.expect("joined").expect("ok"), json!("done"));
}

#[tokio::test]
async fn dropping_an_unfinished_stream_interrupts_it() {
    let (connection, mut server) = pair().await;
    let stream = connection
        .stream("test.forever", json!({}))
        .expect("a stream");
    let (id, _, _) = request_of(receive(&mut server).await);
    drop(stream);
    assert_eq!(
        receive(&mut server).await,
        Message::Interrupt { request_id: id },
        "the server is told to stop"
    );
    assert_eq!(connection.pending_count(), 0);
}

#[tokio::test]
async fn failure_causes_reach_the_caller_typed() {
    let (connection, mut server) = pair().await;
    let failing = tokio::spawn({
        let connection = connection.clone();
        async move { connection.call("test.fail", json!({})).await }
    });
    let (id, _, _) = request_of(receive(&mut server).await);
    send(
        &mut server,
        &Message::exit_fail(id, json!({ "_tag": "TerminalNotRunningError" })),
    )
    .await;
    match failing.await.expect("joined") {
        Err(ClientError::Failed { method, error }) => {
            assert_eq!(method, "test.fail");
            assert_eq!(error["_tag"], "TerminalNotRunningError");
        }
        other => panic!("expected a typed failure, got {other:?}"),
    }

    let dying = tokio::spawn({
        let connection = connection.clone();
        async move { connection.call("test.die", json!({})).await }
    });
    let (id, _, _) = request_of(receive(&mut server).await);
    send(&mut server, &Message::exit_die(id, json!("boom"))).await;
    assert!(matches!(
        dying.await.expect("joined"),
        Err(ClientError::Defect { .. })
    ));
}

#[tokio::test]
async fn a_closed_socket_fails_every_pending_call() {
    let (connection, mut server) = pair().await;
    let mut state = connection.state();
    let pending = tokio::spawn({
        let connection = connection.clone();
        async move { connection.call("test.slow", json!({})).await }
    });
    let mut stream = connection
        .stream("test.stream", json!({}))
        .expect("a stream");
    let _ = receive(&mut server).await;
    let _ = receive(&mut server).await;
    server.close(None).await.expect("closed");
    drop(server);
    assert!(matches!(
        pending.await.expect("joined"),
        Err(ClientError::Closed)
    ));
    assert!(matches!(
        stream.next().await,
        Some(Err(ClientError::Closed))
    ));
    state
        .wait_for(|state| matches!(state, t3_client_runtime::rpc::ConnectionState::Closed(_)))
        .await
        .expect("the state turns closed");
}

#[tokio::test]
async fn calls_after_the_socket_closed_fail_at_once() {
    let (connection, mut server) = pair().await;
    let mut state = connection.state();
    server.close(None).await.expect("closed");
    drop(server);
    state
        .wait_for(|state| matches!(state, t3_client_runtime::rpc::ConnectionState::Closed(_)))
        .await
        .expect("the state turns closed");
    let call = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        connection.call("test.after-close", json!({})),
    )
    .await
    .expect("a call after close never hangs");
    assert!(matches!(call, Err(ClientError::Closed)), "{call:?}");
    assert!(matches!(
        connection.stream("test.after-close", json!({})),
        Err(ClientError::Closed)
    ));
    assert_eq!(connection.pending_count(), 0);
}

#[tokio::test]
async fn a_cancelled_call_is_forgotten_and_interrupted() {
    let (connection, mut server) = pair().await;
    let call = tokio::spawn({
        let connection = connection.clone();
        async move { connection.call("test.slow", json!({})).await }
    });
    let (id, tag, _) = request_of(receive(&mut server).await);
    assert_eq!(tag, "test.slow");
    assert_eq!(connection.pending_count(), 1);
    call.abort();
    assert!(call.await.expect_err("aborted").is_cancelled());
    assert_eq!(
        connection.pending_count(),
        0,
        "the dropped call left nothing behind"
    );
    assert_eq!(
        receive(&mut server).await,
        Message::Interrupt { request_id: id },
        "the server is told to stop"
    );
}
