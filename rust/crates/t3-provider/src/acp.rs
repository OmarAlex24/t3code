//! The shared ACP JSON-RPC 2.0 stdio engine: spawns an agent subprocess, correlates requests and
//! responses by integer id, forwards notifications and agent-to-client requests, and kills the
//! whole process group on shutdown.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::task::{Context, Poll};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

/// Failures of the ACP transport.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum AcpError {
    /// The agent answered the request with a JSON-RPC error object.
    #[error("ACP request failed: {code}: {message}")]
    Rpc {
        /// The JSON-RPC error code.
        code: i64,
        /// The JSON-RPC error message.
        message: String,
        /// The optional JSON-RPC error data.
        data: Option<Value>,
    },
    /// The connection closed before the request was answered.
    #[error("ACP connection closed")]
    Closed,
    /// The agent process could not be spawned.
    #[error("ACP spawn failed: {0}")]
    Spawn(String),
    /// Writing to the agent process failed.
    #[error("ACP write failed: {0}")]
    Io(String),
}

/// What the agent sends that the caller must see: a notification or an agent-to-client request.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpIncoming {
    /// A `method` message without an id.
    Notification {
        /// The notification method.
        method: String,
        /// The notification params, when the agent sent any.
        params: Option<Value>,
    },
    /// A `method` message with an id; answer it with [`AcpConnection::respond`].
    Request {
        /// The agent's request id.
        id: Value,
        /// The request method.
        method: String,
        /// The request params, when the agent sent any.
        params: Option<Value>,
    },
}

/// The pending table plus the connection's closed flag, guarded by one lock so a request can
/// never be inserted after the reader drained the table.
#[derive(Default)]
struct PendingState {
    /// `true` once the reader saw EOF: no new request may be inserted.
    closed: bool,
    /// Requests awaiting their response, by JSON-RPC id.
    requests: HashMap<i64, oneshot::Sender<Result<Value, AcpError>>>,
}

type PendingRequests = Arc<std::sync::Mutex<PendingState>>;

/// One spawned ACP agent: JSON-RPC 2.0 over newline-delimited stdio.
pub struct AcpConnection {
    child: Option<Child>,
    pid: Option<u32>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: Arc<AtomicI64>,
    pending: PendingRequests,
    reader: Option<tokio::task::JoinHandle<()>>,
    stderr: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for AcpConnection {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
        // The child leads its own process group (`process_group(0)`), so killing the group takes
        // every grandchild with it. `shutdown` cleared the pid, so a reaped child is not signalled.
        if let Some(pid) = self.pid {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap_or(i32::MAX)),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

impl AcpConnection {
    /// Spawns `program` with piped stdio and returns the connection plus its incoming stream.
    ///
    /// `cwd` sets the child's working directory; `env` adds environment variables on top of the
    /// inherited environment. The child is killed with its process group on [`Self::shutdown`]
    /// and on drop.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<(Self, mpsc::UnboundedReceiver<AcpIncoming>), AcpError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|error| AcpError::Spawn(error.to_string()))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AcpError::Spawn("the agent has no stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AcpError::Spawn("the agent has no stdout".to_owned()))?;
        let stderr = child.stderr.take();

        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
        let pending: PendingRequests = Arc::new(std::sync::Mutex::new(PendingState::default()));

        // Drain stderr so a chatty agent never blocks on a full pipe.
        let stderr_task = stderr.map(|stderr| {
            tokio::spawn(async move {
                let mut stderr = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    // A lossy read keeps invalid bytes from ending the drainer.
                    match stderr.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = String::from_utf8_lossy(&buf);
                            let trimmed = trimmed.trim_end();
                            if !trimmed.is_empty() {
                                tracing::debug!(target: "t3_provider::acp", "{trimmed}");
                            }
                        }
                    }
                }
            })
        });

        let reader_pending = pending.clone();
        let reader = tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                // `read_until` keeps an invalid byte from ending the connection: the lossy
                // conversion turns it into a replacement character on one line.
                match stdout.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Some(message) = parse_line(&String::from_utf8_lossy(&buf)) {
                            route_message(&message, &incoming_tx, &reader_pending);
                        }
                    }
                }
            }
            // EOF: no later request may be inserted, and every pending one fails with `Closed`.
            let mut pending = reader_pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.closed = true;
            for (_, sender) in pending.requests.drain() {
                let _ = sender.send(Err(AcpError::Closed));
            }
        });

        Ok((
            Self {
                child: Some(child),
                pid,
                stdin: Arc::new(Mutex::new(stdin)),
                next_id: Arc::new(AtomicI64::new(0)),
                pending,
                reader: Some(reader),
                stderr: stderr_task,
            },
            incoming_rx,
        ))
    }

    /// Sends a request and awaits the agent's response.
    ///
    /// The returned future owns its connection handles, so it stays valid across
    /// [`Self::shutdown`]: a request still pending when the connection dies fails with
    /// [`AcpError::Closed`].
    pub fn request(&self, method: &str, params: Value) -> PendingRequest {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (sender, receiver) = oneshot::channel();
        // The reader's EOF drain and this insert share one lock, so a request can never be
        // registered after the drain and wait forever.
        let closed = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.closed {
                drop(sender.send(Err(AcpError::Closed)));
                true
            } else {
                pending.requests.insert(id, sender);
                false
            }
        };
        if closed {
            return PendingRequest {
                stage: Stage::Reading,
                receiver,
            };
        }
        let mut root = serde_json::Map::new();
        root.insert("jsonrpc".to_owned(), json!("2.0"));
        root.insert("id".to_owned(), json!(id));
        root.insert("method".to_owned(), json!(method));
        root.insert("params".to_owned(), params);
        let line = Value::Object(root).to_string();
        let stdin = self.stdin.clone();
        let pending = self.pending.clone();
        let write = async move {
            let mut stdin = stdin.lock().await;
            stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|error| AcpError::Io(error.to_string()))?;
            stdin
                .write_all(b"\n")
                .await
                .map_err(|error| AcpError::Io(error.to_string()))?;
            stdin
                .flush()
                .await
                .map_err(|error| AcpError::Io(error.to_string()))
        };
        // A failed write unregisters the request, so a retry never sees a stale entry.
        let write = async move {
            match write.await {
                Ok(()) => Ok(()),
                Err(error) => {
                    pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .requests
                        .remove(&id);
                    Err(error)
                }
            }
        };
        PendingRequest {
            stage: Stage::Writing(Box::pin(write)),
            receiver,
        }
    }

    /// Sends a notification (a `method` message without an id).
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        let line = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_line(&line.to_string()).await
    }

    /// Answers an agent-to-client request with a result.
    pub async fn respond(&self, id: Value, result: Value) -> Result<(), AcpError> {
        let line = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.write_line(&line.to_string()).await
    }

    /// Answers an agent-to-client request with a JSON-RPC error.
    pub async fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<(), AcpError> {
        let line = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        });
        self.write_line(&line.to_string()).await
    }

    /// Kills the agent's whole process group and waits for the child and reader task.
    pub async fn shutdown(&mut self) {
        self.kill_group();
        if let Some(mut child) = self.child.take() {
            let _ = child.wait().await;
        }
        // The pid is reaped now: neither `Drop` nor a late task may signal it again.
        self.pid = None;
        if let Some(reader) = self.reader.take() {
            reader.abort();
            let _ = reader.await;
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
            let _ = stderr.await;
        }
        // An abort that lands before the reader saw EOF skips its drain: fail what is left here.
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.closed = true;
        for (_, sender) in pending.requests.drain() {
            let _ = sender.send(Err(AcpError::Closed));
        }
    }

    /// The agent's process id, `None` before it spawns or after [`Self::shutdown`] reaped it.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn kill_group(&mut self) {
        if let Some(pid) = self.pid {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap_or(i32::MAX)),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }

    async fn write_line(&self, line: &str) -> Result<(), AcpError> {
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| AcpError::Io(error.to_string()))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|error| AcpError::Io(error.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|error| AcpError::Io(error.to_string()))
    }
}

/// Parses one stdout line; malformed lines are skipped with a warning.
fn parse_line(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(message)) => Some(Value::Object(message)),
        Ok(_) => {
            tracing::warn!(target: "t3_provider::acp", "skipping non-object ACP line");
            None
        }
        Err(error) => {
            tracing::warn!(target: "t3_provider::acp", "skipping malformed ACP line: {error}");
            None
        }
    }
}

/// Routes one decoded agent message to the pending table or the incoming stream.
fn route_message(
    message: &Value,
    incoming: &mpsc::UnboundedSender<AcpIncoming>,
    pending: &PendingRequests,
) {
    let id = message.get("id").cloned();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let params = message.get("params").cloned();
    match (id, method) {
        // A response: `result` or `error` for a request we sent.
        (Some(id), None) => {
            let Some(request_id) = id.as_i64() else {
                tracing::warn!(target: "t3_provider::acp", "response with non-integer id");
                return;
            };
            let sender = {
                let mut pending = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.requests.remove(&request_id)
            };
            let Some(sender) = sender else { return };
            let result = if let Some(error) = message.get("error") {
                let code = error
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or_default();
                let message_text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Err(AcpError::Rpc {
                    code,
                    message: message_text,
                    data: error.get("data").cloned(),
                })
            } else {
                Ok(message.get("result").cloned().unwrap_or(Value::Null))
            };
            let _ = sender.send(result);
        }
        // An agent-to-client request.
        (Some(id), Some(method)) => {
            let _ = incoming.send(AcpIncoming::Request { id, method, params });
        }
        // A notification.
        (None, Some(method)) => {
            let _ = incoming.send(AcpIncoming::Notification { method, params });
        }
        (None, None) => {
            tracing::warn!(target: "t3_provider::acp", "message without id or method");
        }
    }
}

/// The write/read stages of the future [`AcpConnection::request`] returns.
enum Stage {
    /// The request line is still being written to the agent's stdin.
    Writing(Pin<Box<dyn Future<Output = Result<(), AcpError>> + Send>>),
    /// The agent's response is awaited on the oneshot channel.
    Reading,
}

/// A request the agent has not answered yet; awaiting it yields the response. It owns its
/// connection handles, so it survives [`AcpConnection::shutdown`]: the reader fails every
/// pending request with [`AcpError::Closed`] when the agent's stdout hits EOF.
pub struct PendingRequest {
    stage: Stage,
    receiver: oneshot::Receiver<Result<Value, AcpError>>,
}

impl Future for PendingRequest {
    type Output = Result<Value, AcpError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        loop {
            let stage = std::mem::replace(&mut self.stage, Stage::Reading);
            match stage {
                Stage::Writing(mut write) => match write.as_mut().poll(cx) {
                    Poll::Ready(Ok(())) => {}
                    Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                    Poll::Pending => {
                        self.stage = Stage::Writing(write);
                        return Poll::Pending;
                    }
                },
                Stage::Reading => {
                    return match Pin::new(&mut self.receiver).poll(cx) {
                        Poll::Ready(Ok(result)) => Poll::Ready(result),
                        // The sender vanished without a result: the connection died.
                        Poll::Ready(Err(_)) => Poll::Ready(Err(AcpError::Closed)),
                        Poll::Pending => Poll::Pending,
                    };
                }
            }
        }
    }
}

/// The ACP session helpers: `initialize`, `session/new`, `session/prompt` and `session/cancel`.
pub struct AcpSession {
    connection: AcpConnection,
}

impl AcpSession {
    /// Wraps `connection` in the session helpers.
    #[must_use]
    pub fn new(connection: AcpConnection) -> Self {
        Self { connection }
    }

    /// The wrapped connection, for `notify`/`respond`/`shutdown`.
    #[must_use]
    pub fn connection(&self) -> &AcpConnection {
        &self.connection
    }

    /// The wrapped connection, mutably, for `shutdown`.
    #[must_use]
    pub fn connection_mut(&mut self) -> &mut AcpConnection {
        &mut self.connection
    }

    /// Sends `initialize` with protocol version 1 and empty client capabilities.
    pub async fn initialize(&self) -> Result<Value, AcpError> {
        self.connection
            .request(
                "initialize",
                json!({ "protocolVersion": 1, "clientCapabilities": {} }),
            )
            .await
    }

    /// Creates a session for `cwd` and returns its `sessionId`.
    pub async fn new_session(&self, cwd: &Path) -> Result<String, AcpError> {
        let result = self
            .connection
            .request(
                "session/new",
                json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
            )
            .await?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| AcpError::Rpc {
                code: -32603,
                message: "session/new response has no sessionId".to_owned(),
                data: Some(result),
            })
    }

    /// Prompts `session_id` with `text` and returns the `stopReason`.
    pub async fn prompt(&self, session_id: &str, text: &str) -> Result<String, AcpError> {
        let result = self
            .connection
            .request(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": text }],
                }),
            )
            .await?;
        result
            .get("stopReason")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| AcpError::Rpc {
                code: -32603,
                message: "session/prompt response has no stopReason".to_owned(),
                data: Some(result),
            })
    }

    /// Cancels active work on `session_id` with a `session/cancel` notification.
    pub async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        self.connection
            .notify("session/cancel", json!({ "sessionId": session_id }))
            .await
    }
}
