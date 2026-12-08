//! The Effect RPC v4.2 JSON client over one WebSocket.
//!
//! Unary calls wait for their `Exit`. Streams receive `Chunk`s and send the `Ack` when the
//! consumer takes a chunk's last value: the server sends the next chunk only after that `Ack`, so
//! a slow consumer slows its own stream without blocking any other call on the socket. Dropping an
//! unfinished stream interrupts it on the server.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use t3_rpc::codec::{
    CauseEncoded, ExitEncoded, Message, RequestId, decode_from_server, encode_message,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite;

use crate::auth::{AccessToken, ServerEndpoint};
use crate::error::ClientError;

/// How often an idle socket sends a keepalive `Ping`.
const KEEPALIVE: Duration = Duration::from_secs(15);

/// Where the socket stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// The socket is open.
    Open,
    /// The socket closed; the text says why.
    Closed(String),
}

enum Outgoing {
    Rpc(Message),
    Close,
}

enum StreamEvent {
    Chunk(Vec<Value>),
    End(Result<(), ClientError>),
}

enum Pending {
    Unary {
        method: String,
        reply: oneshot::Sender<Result<Value, ClientError>>,
    },
    Stream {
        method: String,
        events: mpsc::UnboundedSender<StreamEvent>,
    },
}

impl Pending {
    fn fail(self, error: ClientError) {
        match self {
            Pending::Unary { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Pending::Stream { events, .. } => {
                let _ = events.send(StreamEvent::End(Err(error)));
            }
        }
    }
}

/// The calls waiting on the server, and whether the socket is gone; one lock so a call can never
/// register after the close drained the map.
#[derive(Default)]
struct Registry {
    pending: HashMap<String, Pending>,
    closed: bool,
}

struct Shared {
    outgoing: mpsc::UnboundedSender<Outgoing>,
    registry: Mutex<Registry>,
    next_id: AtomicU64,
    state: watch::Sender<ConnectionState>,
}

impl Shared {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: Message) -> Result<(), ClientError> {
        self.outgoing
            .send(Outgoing::Rpc(message))
            .map_err(|_closed| ClientError::Closed)
    }

    /// Records a call, unless the socket already closed.
    fn register(&self, key: String, pending: Pending) -> Result<(), ClientError> {
        let mut registry = self.registry();
        if registry.closed {
            return Err(ClientError::Closed);
        }
        registry.pending.insert(key, pending);
        Ok(())
    }

    fn remove(&self, key: &str) -> Option<Pending> {
        self.registry().pending.remove(key)
    }

    fn fail_all(&self, error: &ClientError) {
        let drained: Vec<Pending> = self
            .registry()
            .pending
            .drain()
            .map(|(_, pending)| pending)
            .collect();
        for pending in drained {
            pending.fail(error.clone());
        }
    }

    /// Marks the socket closed for good: pending and later calls fail, both loops stop.
    fn close(&self, reason: String) {
        let drained: Vec<Pending> = {
            let mut registry = self.registry();
            registry.closed = true;
            registry
                .pending
                .drain()
                .map(|(_, pending)| pending)
                .collect()
        };
        for pending in drained {
            pending.fail(ClientError::Closed);
        }
        self.state.send_if_modified(|state| {
            if matches!(state, ConnectionState::Closed(_)) {
                return false;
            }
            *state = ConnectionState::Closed(reason);
            true
        });
        let _ = self.outgoing.send(Outgoing::Close);
    }
}

/// Forgets a unary call whose future was dropped before its `Exit`, and interrupts it on the server.
struct UnaryGuard<'a> {
    shared: &'a Shared,
    id: RequestId,
}

impl Drop for UnaryGuard<'_> {
    fn drop(&mut self) {
        if self.shared.remove(&request_key(&self.id)).is_some() {
            let _ = self.shared.send(Message::Interrupt {
                request_id: self.id.clone(),
            });
        }
    }
}

/// Closes the socket when the last connection handle (or stream) goes away.
struct CloseOnDrop(mpsc::UnboundedSender<Outgoing>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(Outgoing::Close);
    }
}

/// One open RPC socket; cheap to clone, closed when the last clone and stream are dropped.
#[derive(Clone)]
pub struct RpcConnection {
    shared: Arc<Shared>,
    guard: Arc<CloseOnDrop>,
}

fn request_key(id: &RequestId) -> String {
    match id {
        RequestId::String(text) => text.clone(),
        RequestId::Number(number) => number.to_string(),
    }
}

/// The value of an `Exit`, or the error its first cause carries.
fn exit_result(method: &str, exit: ExitEncoded) -> Result<Value, ClientError> {
    match exit {
        ExitEncoded::Success { value } => Ok(value),
        ExitEncoded::Failure { cause } => Err(match cause.into_iter().next() {
            Some(CauseEncoded::Fail { error }) => ClientError::Failed {
                method: method.to_owned(),
                error,
            },
            Some(CauseEncoded::Die { defect }) => ClientError::Defect {
                method: method.to_owned(),
                defect,
            },
            Some(CauseEncoded::Interrupt { .. }) => ClientError::Interrupted {
                method: method.to_owned(),
            },
            None => ClientError::Defect {
                method: method.to_owned(),
                defect: Value::Null,
            },
        }),
    }
}

fn websocket_error(error: tungstenite::Error) -> ClientError {
    match error {
        tungstenite::Error::Http(response) => ClientError::Auth {
            status: response.status().as_u16(),
            body: response
                .body()
                .as_ref()
                .map(|body| String::from_utf8_lossy(body).into_owned())
                .unwrap_or_default(),
        },
        other => ClientError::WebSocket(other.to_string()),
    }
}

impl RpcConnection {
    /// Opens `/ws` with the bearer credential in the `Authorization` header.
    pub async fn connect(
        endpoint: &ServerEndpoint,
        token: &AccessToken,
    ) -> Result<Self, ClientError> {
        use tungstenite::client::IntoClientRequest as _;
        let mut request = endpoint
            .ws_url()
            .into_client_request()
            .map_err(websocket_error)?;
        let bearer = format!("Bearer {}", token.token)
            .parse()
            .map_err(|_invalid| ClientError::WebSocket("the bearer is not a header".into()))?;
        request
            .headers_mut()
            .insert(tungstenite::http::header::AUTHORIZATION, bearer);
        let (socket, _response) = tokio_tungstenite::connect_async(request)
            .await
            .map_err(websocket_error)?;
        Ok(Self::from_socket(socket))
    }

    /// Runs the protocol over an already open socket.
    pub fn from_socket<S>(socket: WebSocketStream<S>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (outgoing, outgoing_rx) = mpsc::unbounded_channel();
        let (state, _) = watch::channel(ConnectionState::Open);
        let shared = Arc::new(Shared {
            outgoing: outgoing.clone(),
            registry: Mutex::new(Registry::default()),
            next_id: AtomicU64::new(0),
            state,
        });
        let (sink, stream) = socket.split();
        tokio::spawn(write_loop(sink, outgoing_rx, Arc::clone(&shared)));
        tokio::spawn(read_loop(stream, Arc::clone(&shared)));
        Self {
            shared,
            guard: Arc::new(CloseOnDrop(outgoing)),
        }
    }

    /// Watches the socket state.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<ConnectionState> {
        self.shared.state.subscribe()
    }

    fn next_request_id(&self) -> RequestId {
        RequestId::String(
            self.shared
                .next_id
                .fetch_add(1, Ordering::SeqCst)
                .to_string(),
        )
    }

    fn request(id: RequestId, method: &str, payload: Value) -> Message {
        Message::Request {
            id,
            tag: method.to_owned(),
            payload,
            headers: Vec::new(),
            is_notification: None,
            discard: None,
            trace_id: None,
            span_id: None,
            sampled: None,
        }
    }

    /// Calls a unary method and waits for its value. Dropping the future first interrupts it.
    pub async fn call(&self, method: &str, payload: Value) -> Result<Value, ClientError> {
        let id = self.next_request_id();
        let (reply, answer) = oneshot::channel();
        self.shared.register(
            request_key(&id),
            Pending::Unary {
                method: method.to_owned(),
                reply,
            },
        )?;
        let _guard = UnaryGuard {
            shared: &self.shared,
            id: id.clone(),
        };
        self.shared.send(Self::request(id, method, payload))?;
        answer.await.unwrap_or(Err(ClientError::Closed))
    }

    /// Starts a streaming method; values arrive through [`RpcStream::next`].
    pub fn stream(&self, method: &str, payload: Value) -> Result<RpcStream, ClientError> {
        let id = self.next_request_id();
        let key = request_key(&id);
        let (events, events_rx) = mpsc::unbounded_channel();
        self.shared.register(
            key.clone(),
            Pending::Stream {
                method: method.to_owned(),
                events,
            },
        )?;
        if let Err(error) = self.shared.send(Self::request(id.clone(), method, payload)) {
            self.shared.remove(&key);
            return Err(error);
        }
        Ok(RpcStream {
            shared: Arc::clone(&self.shared),
            _guard: Arc::clone(&self.guard),
            id,
            events: events_rx,
            buffered: VecDeque::new(),
            ack_due: false,
            finished: false,
        })
    }

    /// How many calls and streams are waiting on the server.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.shared.registry().pending.len()
    }
}

/// One server stream. Each `next` takes a value; taking a chunk's last value acknowledges it.
pub struct RpcStream {
    shared: Arc<Shared>,
    _guard: Arc<CloseOnDrop>,
    id: RequestId,
    events: mpsc::UnboundedReceiver<StreamEvent>,
    buffered: VecDeque<Value>,
    ack_due: bool,
    finished: bool,
}

impl RpcStream {
    /// The next value, `None` once the server ended the stream, or the error that ended it.
    pub async fn next(&mut self) -> Option<Result<Value, ClientError>> {
        loop {
            if let Some(value) = self.buffered.pop_front() {
                if self.buffered.is_empty() && self.ack_due {
                    self.ack_due = false;
                    let _ = self.shared.send(Message::Ack {
                        request_id: self.id.clone(),
                    });
                }
                return Some(Ok(value));
            }
            if self.finished {
                return None;
            }
            match self.events.recv().await {
                Some(StreamEvent::Chunk(values)) => {
                    self.buffered.extend(values);
                    self.ack_due = true;
                }
                Some(StreamEvent::End(Ok(()))) => {
                    self.finished = true;
                    return None;
                }
                Some(StreamEvent::End(Err(error))) => {
                    self.finished = true;
                    return Some(Err(error));
                }
                None => {
                    self.finished = true;
                    return Some(Err(ClientError::Closed));
                }
            }
        }
    }
}

impl Drop for RpcStream {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if self.shared.remove(&request_key(&self.id)).is_some() {
            let _ = self.shared.send(Message::Interrupt {
                request_id: self.id.clone(),
            });
        }
    }
}

async fn write_loop<S>(
    mut sink: futures_util::stream::SplitSink<WebSocketStream<S>, tungstenite::Message>,
    mut outgoing: mpsc::UnboundedReceiver<Outgoing>,
    shared: Arc<Shared>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    keepalive.tick().await;
    let reason = loop {
        let message = tokio::select! {
            next = outgoing.recv() => match next {
                Some(Outgoing::Rpc(message)) => message,
                Some(Outgoing::Close) | None => break "closed".to_owned(),
            },
            _ = keepalive.tick() => Message::Ping,
        };
        let Ok(text) = encode_message(&message) else {
            continue;
        };
        if let Err(error) = sink.send(tungstenite::Message::Text(text.into())).await {
            break error.to_string();
        }
    };
    shared.close(reason);
    let _ = sink.close().await;
}

async fn read_loop<S>(
    mut stream: futures_util::stream::SplitStream<WebSocketStream<S>>,
    shared: Arc<Shared>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let reason = loop {
        let frame = match stream.next().await {
            Some(Ok(tungstenite::Message::Text(text))) => text,
            Some(Ok(tungstenite::Message::Close(frame))) => {
                break frame.map_or_else(|| "closed".to_owned(), |frame| frame.reason.to_string());
            }
            Some(Ok(_)) => continue,
            Some(Err(error)) => break error.to_string(),
            None => break "closed".to_owned(),
        };
        match decode_from_server(frame.as_str()) {
            Ok(messages) => {
                for message in messages {
                    handle_message(&shared, message);
                }
            }
            Err(error) => tracing::warn!(%error, "dropped an undecodable server frame"),
        }
    };
    shared.close(reason);
}

fn handle_message(shared: &Shared, message: Message) {
    match message {
        Message::Chunk { request_id, values } => {
            let key = request_key(&request_id);
            let mut registry = shared.registry();
            let delivered = match registry.pending.get(&key) {
                Some(Pending::Stream { events, .. }) => {
                    events.send(StreamEvent::Chunk(values)).is_ok()
                }
                _ => true,
            };
            if !delivered {
                registry.pending.remove(&key);
                drop(registry);
                let _ = shared.send(Message::Interrupt { request_id });
            }
        }
        Message::Exit { request_id, exit } => {
            let removed = shared.remove(&request_key(&request_id));
            match removed {
                Some(Pending::Unary { method, reply }) => {
                    let _ = reply.send(exit_result(&method, exit));
                }
                Some(Pending::Stream { method, events }) => {
                    let end = exit_result(&method, exit).map(drop);
                    let _ = events.send(StreamEvent::End(end));
                }
                None => {}
            }
        }
        Message::Defect { defect } => shared.fail_all(&ClientError::Defect {
            method: "connection".to_owned(),
            defect,
        }),
        Message::ClientProtocolError { error, request_ids } => {
            let keys: Vec<String> = request_ids
                .unwrap_or_default()
                .iter()
                .map(request_key)
                .collect();
            let failed: Vec<(String, Pending)> = {
                let mut registry = shared.registry();
                if keys.is_empty() {
                    registry.pending.drain().collect()
                } else {
                    keys.iter()
                        .filter_map(|key| {
                            registry
                                .pending
                                .remove(key)
                                .map(|entry| (key.clone(), entry))
                        })
                        .collect()
                }
            };
            for (_, entry) in failed {
                let method = match &entry {
                    Pending::Unary { method, .. } | Pending::Stream { method, .. } => {
                        method.clone()
                    }
                };
                entry.fail(ClientError::Defect {
                    method,
                    defect: error.clone(),
                });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exit_results_map_each_cause() {
        assert_eq!(
            exit_result("m", ExitEncoded::Success { value: json!(1) }).unwrap(),
            json!(1)
        );
        let failed = exit_result(
            "m",
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Fail {
                    error: json!({"_tag": "E"}),
                }],
            },
        );
        assert!(
            matches!(failed, Err(ClientError::Failed { ref error, .. }) if error["_tag"] == "E")
        );
        let died = exit_result(
            "m",
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Die {
                    defect: json!("boom"),
                }],
            },
        );
        assert!(matches!(died, Err(ClientError::Defect { .. })));
        let interrupted = exit_result(
            "m",
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Interrupt { fiber_id: None }],
            },
        );
        assert!(matches!(interrupted, Err(ClientError::Interrupted { .. })));
        let empty = exit_result("m", ExitEncoded::Failure { cause: vec![] });
        assert!(matches!(empty, Err(ClientError::Defect { .. })));
    }

    #[test]
    fn numeric_and_string_request_ids_share_one_key_space() {
        assert_eq!(request_key(&RequestId::from("7")), "7");
        assert_eq!(request_key(&RequestId::from(7_u64)), "7");
    }
}
