//! The `opencode` driver family: the OpenCode HTTP+SSE server protocol (`opencode2-http.sse`,
//! `packages/provider-opencode/src/server/v2/adapter.ts`).
//!
//! The driver either talks to a running server (`base_url`) or spawns `opencode serve` and parses
//! the listening URL off its stdout. It creates (or resumes) a session over HTTP, subscribes to
//! the SSE event stream *before* sending the prompt, maps `message.part.*`, `permission.*`,
//! `session.idle`, and `session.error` events onto [`ProviderRuntimeEvent`]s, answers permission
//! asks over HTTP, interrupts with `POST /session/:id/abort`, and reconnects the event stream once
//! before failing the turn.

use std::collections::HashSet;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Method;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::drivers::{ApprovalBroker, ApprovalDecision, NdjsonLine, NdjsonProcess, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// Where the payload of one SSE event carries the session id, for both wire generations.
const SESSION_ID_POINTERS: [&str; 3] = ["/properties/sessionID", "/data/sessionID", "/sessionID"];

/// How to reach (or launch) the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeDriverConfig {
    /// The executable to spawn when no `base_url` is set.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
    /// The server's base URL; when set the driver does not spawn a process.
    pub base_url: Option<String>,
}

impl Default for OpenCodeDriverConfig {
    fn default() -> Self {
        Self {
            program: "opencode".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            base_url: None,
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct OpenCodeDriver {
    config: OpenCodeDriverConfig,
    approvals: ApprovalBroker,
}

/// How long the driver waits for the server's listening line after spawning it.
const LISTEN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the driver waits for the server to exit on its own after the turn settled.
const RESULT_EXIT_GRACE: Duration = Duration::from_secs(1);

/// How long a terminal event waits for pending permission replies before abandoning them.
const PERMISSION_REPLY_GRACE: Duration = Duration::from_secs(2);

/// A frame parsed off the SSE stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// The `event:` field, if the server set one.
    pub event: Option<String>,
    /// The `data:` payload, multi-line data joined with `\n`.
    pub data: String,
}

/// An incremental SSE stream parser: pure over bytes, chunk boundaries and CRLF safe.
#[derive(Debug, Default)]
pub struct SseStreamParser {
    buffer: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    last_event_id: String,
}

impl SseStreamParser {
    /// A fresh parser.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one chunk; returns every event the chunk completed.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if let Some(event) = self.consume_line(&line) {
                events.push(event);
            }
        }
        events
    }

    /// The `id:` of the last dispatched event, for reconnects.
    #[must_use]
    pub fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    fn consume_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            if self.data.is_empty() {
                self.event = None;
                return None;
            }
            let event = SseEvent {
                event: self.event.take(),
                data: self.data.join("\n"),
            };
            self.data.clear();
            return Some(event);
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "data" => self.data.push(value.to_owned()),
            "event" => self.event = Some(value.to_owned()),
            "id" => value.clone_into(&mut self.last_event_id),
            _ => {}
        }
        None
    }
}

/// A message the SSE task sends to the driver's main loop.
enum StreamMessage {
    /// One parsed event frame.
    Event(SseEvent),
    /// The stream ended (EOF or transport error); the driver may reconnect once. The payload is
    /// the last `id:` the stream sent, for the reconnect's `Last-Event-ID` header.
    Ended(Option<String>),
    /// The server answered the subscription with a non-success status.
    Rejected(u16),
}

/// An HTTP reply the broker task produced and the main loop must send.
struct PermissionReply {
    request_id: String,
    decision: ApprovalDecision,
}

type HttpClient = Client<HttpConnector, Full<Bytes>>;

impl OpenCodeDriver {
    /// A driver that talks to `config.base_url` when set, else spawns `config.program serve`.
    #[must_use]
    pub fn new(config: OpenCodeDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The connection config.
    #[must_use]
    pub fn config(&self) -> &OpenCodeDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    fn client() -> HttpClient {
        Client::builder(TokioExecutor::new()).build(HttpConnector::new())
    }

    /// The argv the server is spawned with: `serve` plus the configured arguments.
    fn serve_args(&self) -> Vec<String> {
        let mut args = vec!["serve".to_owned()];
        args.extend(self.config.args.iter().cloned());
        args
    }

    /// The base URL to talk to, spawning the server when no `base_url` is set.
    async fn resolve_base_url(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    ) -> Result<(Option<String>, Option<NdjsonProcess>), ProviderError> {
        if let Some(base_url) = self.config.base_url.clone() {
            return Ok((Some(base_url), None));
        }
        let (mut process, mut lines) = NdjsonProcess::spawn(
            &self.config.program,
            &self.serve_args(),
            None,
            &self.config.env,
        )?;
        let listening = tokio::time::timeout(LISTEN_TIMEOUT, async {
            loop {
                match lines.recv().await {
                    Some(NdjsonLine::Text(line)) => {
                        if let Some(url) = parse_listening_url(&line) {
                            return Some(url);
                        }
                    }
                    Some(NdjsonLine::Json(_)) => {}
                    None => return None,
                }
            }
        })
        .await
        .ok()
        .flatten();
        if let Some(url) = listening {
            Ok((Some(url), Some(process)))
        } else {
            let tail = process.stderr_tail().join("\n");
            let message = if tail.is_empty() {
                "the opencode server exited before it started listening".to_owned()
            } else {
                tail
            };
            emit(events, ProviderRuntimeEvent::TurnFailed { message })?;
            process.shutdown(Duration::ZERO).await;
            Ok((None, Some(process)))
        }
    }

    /// `POST`s `body` to `{base_url}{path}` and returns the response body as JSON; a non-success
    /// status is a [`ProviderError`], never a body to parse.
    async fn post_json(
        &self,
        base_url: &str,
        path: &str,
        body: Value,
    ) -> Result<Value, ProviderError> {
        let uri = format!("{base_url}{path}");
        let request = hyper::Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body.to_string())))
            .map_err(|error| ProviderError::Transport(error.to_string()))?;
        let response = Self::client()
            .request(request)
            .await
            .map_err(|error| ProviderError::Transport(error.to_string()))?;
        if !response.status().is_success() {
            return Err(ProviderError::Transport(format!(
                "the opencode server replied {} to {path}",
                response.status().as_u16()
            )));
        }
        let collected = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Transport(error.to_string()))?;
        serde_json::from_slice(&collected.to_bytes()).map_err(|error| {
            ProviderError::Transport(format!(
                "the opencode server returned invalid JSON: {error}"
            ))
        })
    }

    /// Opens the SSE event stream; returns the task join handle and the message receiver.
    fn spawn_stream(
        base_url: &str,
        last_event_id: Option<String>,
    ) -> (
        tokio::task::JoinHandle<()>,
        mpsc::UnboundedReceiver<StreamMessage>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel::<StreamMessage>();
        let url = format!("{base_url}/event");
        let client = Self::client();
        let handle = tokio::spawn(async move {
            let mut builder = hyper::Request::builder()
                .method(Method::GET)
                .uri(url)
                .header("accept", "text/event-stream");
            if let Some(last_event_id) = last_event_id {
                builder = builder.header("last-event-id", last_event_id);
            }
            let Ok(request) = builder.body(Full::new(Bytes::new())) else {
                let _ = tx.send(StreamMessage::Ended(None));
                return;
            };
            let Ok(response) = client.request(request).await else {
                let _ = tx.send(StreamMessage::Ended(None));
                return;
            };
            if !response.status().is_success() {
                let _ = tx.send(StreamMessage::Rejected(response.status().as_u16()));
                return;
            }
            let mut body = response.into_body();
            let mut parser = SseStreamParser::new();
            while let Some(Ok(frame)) = body.frame().await {
                if let Ok(chunk) = frame.into_data() {
                    for event in parser.feed(&chunk) {
                        if tx.send(StreamMessage::Event(event)).is_err() {
                            return;
                        }
                    }
                }
            }
            let last_event_id =
                (!parser.last_event_id().is_empty()).then(|| parser.last_event_id().to_owned());
            let _ = tx.send(StreamMessage::Ended(last_event_id));
        });
        (handle, rx)
    }

    /// The session id one SSE event names, when it names one.
    fn event_session_id(value: &Value) -> Option<&str> {
        SESSION_ID_POINTERS.iter().find_map(|pointer| {
            value
                .pointer(pointer)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
    }

    /// `false` when the event belongs to another session; those never touch our turn.
    fn event_belongs_to_session(value: &Value, session_id: &str) -> bool {
        match Self::event_session_id(value) {
            Some(id) => id == session_id,
            None => true,
        }
    }

    /// Maps one SSE event frame: non-terminal runtime events are emitted inline, terminal ones
    /// (`session.idle`, `session.error`) come back as `Some`.
    // reason: the SSE event-kind match arms are a cohesive protocol-to-runtime-event mapping.
    #[allow(clippy::too_many_lines)]
    fn handle_event(
        &self,
        thread_id: &str,
        event: &SseEvent,
        session_id: &str,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        state: &mut OpenCodeState,
        reply_tx: &mpsc::UnboundedSender<PermissionReply>,
    ) -> Result<Option<ProviderRuntimeEvent>, ProviderError> {
        let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
            return Ok(None);
        };
        if !Self::event_belongs_to_session(&value, session_id) {
            return Ok(None);
        }
        let payload = value
            .get("properties")
            .or_else(|| value.get("data"))
            .unwrap_or(&Value::Null);
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "message.part.delta" => {
                let delta = payload
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return Ok(None);
                }
                let part_id = payload
                    .get("partID")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                state.saw_part_delta.insert(part_id.clone());
                emit(
                    events,
                    ProviderRuntimeEvent::AssistantDelta {
                        item_key: part_id,
                        text: delta.to_owned(),
                    },
                )?;
                Ok(None)
            }
            "message.part.updated" => {
                let Some(part) = payload.get("part") else {
                    return Ok(None);
                };
                let part_type = part.get("type").and_then(Value::as_str).unwrap_or_default();
                let part_id = part
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match part_type {
                    "text" | "reasoning" => {
                        if state.saw_part_delta.contains(&part_id) {
                            return Ok(None);
                        }
                        state.seen_text_parts.push(part_id.clone());
                        let text = part.get("text").and_then(Value::as_str).unwrap_or_default();
                        if text.is_empty() {
                            return Ok(None);
                        }
                        state.saw_part_delta.insert(part_id.clone());
                        let event = if part_type == "reasoning" {
                            ProviderRuntimeEvent::ReasoningDelta {
                                item_key: part_id,
                                text: text.to_owned(),
                            }
                        } else {
                            ProviderRuntimeEvent::AssistantDelta {
                                item_key: part_id,
                                text: text.to_owned(),
                            }
                        };
                        emit(events, event)?;
                        Ok(None)
                    }
                    "tool" => {
                        let status = part
                            .pointer("/state/status")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match status {
                            "completed" | "error" => {
                                state.started_tools.retain(|id| *id != part_id);
                                emit(
                                    events,
                                    ProviderRuntimeEvent::ToolCallCompleted {
                                        item_key: part_id,
                                        output: part
                                            .pointer("/state/output")
                                            .cloned()
                                            .unwrap_or(Value::Null),
                                        success: status != "error",
                                    },
                                )?;
                                Ok(None)
                            }
                            _ => {
                                if state.started_tools.contains(&part_id) {
                                    return Ok(None);
                                }
                                state.started_tools.push(part_id.clone());
                                let tool_name =
                                    part.get("tool").and_then(Value::as_str).unwrap_or("tool");
                                let kind = match tool_name {
                                    "bash" => Some("execute".to_owned()),
                                    "edit" | "write" | "patch" => Some("edit".to_owned()),
                                    "read" => Some("read".to_owned()),
                                    "grep" | "glob" | "list" => Some("search".to_owned()),
                                    _ => None,
                                };
                                emit(
                                    events,
                                    ProviderRuntimeEvent::ToolCallStarted {
                                        item_key: part_id,
                                        title: tool_name.to_owned(),
                                        input: part
                                            .pointer("/state/input")
                                            .cloned()
                                            .unwrap_or(Value::Null),
                                        kind,
                                    },
                                )?;
                                Ok(None)
                            }
                        }
                    }
                    _ => Ok(None),
                }
            }
            "permission.asked" | "permission.updated" => {
                let request_id = payload
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if request_id.is_empty() || state.pending_permissions.contains(&request_id) {
                    return Ok(None);
                }
                state.pending_permissions.push(request_id.clone());
                emit(
                    events,
                    ProviderRuntimeEvent::ApprovalRequested {
                        request_id: request_id.clone(),
                        kind: payload
                            .get("permission")
                            .and_then(Value::as_str)
                            .unwrap_or("permission")
                            .to_owned(),
                        title: payload
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("permission")
                            .to_owned(),
                        detail: payload.clone(),
                    },
                )?;
                let receiver = self.approvals.register(thread_id, &request_id);
                let reply_tx = reply_tx.clone();
                let waiter_id = request_id.clone();
                let handle = tokio::spawn(async move {
                    let decision = receiver.await.unwrap_or(ApprovalDecision::Cancel);
                    let _ = reply_tx.send(PermissionReply {
                        request_id: waiter_id,
                        decision,
                    });
                });
                state.pending_approvals.push((request_id, handle));
                Ok(None)
            }
            "session.idle" => Ok(Some(ProviderRuntimeEvent::TurnCompleted {
                stop_reason: "idle".to_owned(),
            })),
            "session.error" => {
                let message = payload
                    .pointer("/error/name")
                    .and_then(Value::as_str)
                    .or_else(|| payload.pointer("/error/message").and_then(Value::as_str))
                    .unwrap_or("the opencode session failed")
                    .to_owned();
                Ok(Some(ProviderRuntimeEvent::TurnFailed { message }))
            }
            "session.text.delta" | "session.reasoning.delta" => {
                let delta = payload
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return Ok(None);
                }
                let item_key = payload
                    .get("assistantMessageID")
                    .and_then(Value::as_str)
                    .or_else(|| payload.get("partID").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_owned();
                let event = if kind == "session.reasoning.delta" {
                    ProviderRuntimeEvent::ReasoningDelta {
                        item_key,
                        text: delta.to_owned(),
                    }
                } else {
                    ProviderRuntimeEvent::AssistantDelta {
                        item_key,
                        text: delta.to_owned(),
                    }
                };
                emit(events, event)?;
                Ok(None)
            }
            "session.execution.succeeded" => Ok(Some(ProviderRuntimeEvent::TurnCompleted {
                stop_reason: "completed".to_owned(),
            })),
            "session.execution.interrupted" => Ok(Some(ProviderRuntimeEvent::TurnInterrupted)),
            "session.execution.failed" => {
                let message = payload
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| payload.pointer("/error/type").and_then(Value::as_str))
                    .unwrap_or("the opencode session failed")
                    .to_owned();
                Ok(Some(ProviderRuntimeEvent::TurnFailed { message }))
            }
            _ => Ok(None),
        }
    }

    /// Drops every pending approval: the broker forgets the request and its waiter is aborted.
    fn forget_approvals(&self, thread_id: &str, state: &mut OpenCodeState) {
        for (request_id, handle) in state.pending_approvals.drain(..) {
            self.approvals.forget(thread_id, &request_id);
            handle.abort();
        }
        state.pending_permissions.clear();
    }

    /// The HTTP body answering a permission request with `decision`
    /// (`OpenCodeRuntime.toOpenCodePermissionReply`): a session-wide accept is `"always"`.
    fn permission_reply_body(decision: ApprovalDecision) -> Value {
        match decision {
            ApprovalDecision::Accept => json!({"response": "once"}),
            ApprovalDecision::AcceptForSession => json!({"response": "always"}),
            ApprovalDecision::Decline | ApprovalDecision::Cancel => json!({"response": "reject"}),
        }
    }

    /// The body of the turn's prompt request. A `provider/model` slug splits on its first `/`.
    fn prompt_body(request: &ProviderTurnRequest) -> Value {
        let mut prompt = json!({
            "messageID": format!("msg_{}", request.run_id),
            "parts": [{"type": "text", "text": request.input_text}],
        });
        if let Some(model) = request.model.as_deref() {
            prompt["model"] = match split_model_slug(model) {
                Some((provider_id, model_id)) => {
                    json!({"providerID": provider_id, "modelID": model_id})
                }
                None => json!({"providerID": "opencode", "modelID": model}),
            };
        }
        prompt
    }

    // reason: the turn's connect-subscribe-prompt-then-dispatch flow is one cohesive loop.
    #[allow(clippy::too_many_lines)]
    async fn run_turn_inner(
        &self,
        base_url: &str,
        request: &ProviderTurnRequest,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        mut interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let session_id = if let Some(resume) = request.resume.clone() {
            resume
        } else {
            // A server that refuses the session create is a transport failure, not a turn.
            let response = self.post_json(base_url, "/session", json!({})).await?;
            response
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        if session_id.is_empty() {
            emit(
                events,
                ProviderRuntimeEvent::TurnFailed {
                    message: "the opencode session response carried no id".to_owned(),
                },
            )?;
            return Ok(());
        }
        emit(
            events,
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: session_id.clone(),
            },
        )?;

        // Subscribe before prompting so no event is missed.
        let (mut stream, mut stream_rx) = Self::spawn_stream(base_url, None);
        let mut reconnected = false;
        let mut last_event_id: Option<String> = None;

        if let Err(error) = self
            .post_json(
                base_url,
                &format!("/session/{session_id}/prompt_async"),
                Self::prompt_body(request),
            )
            .await
        {
            stream.abort();
            return Err(error);
        }
        emit(
            events,
            ProviderRuntimeEvent::TurnStarted {
                native_turn_id: format!("msg_{}", request.run_id),
            },
        )?;

        let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<PermissionReply>();
        let mut state = OpenCodeState::default();
        let mut interrupt_watch_closed = false;
        let mut pending_terminal: Option<ProviderRuntimeEvent> = None;
        let mut stream_alive = true;

        loop {
            let next_tick = async {
                if pending_terminal.is_some() && !state.pending_permissions.is_empty() {
                    tokio::time::sleep(PERMISSION_REPLY_GRACE).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                message = stream_rx.recv(), if stream_alive => {
                    match message {
                        Some(StreamMessage::Event(event)) => {
                            if let Some(terminal) = self
                                .handle_event(
                                    &request.thread_id,
                                    &event,
                                    &session_id,
                                    events,
                                    &mut state,
                                    &reply_tx,
                                )?
                            {
                                if state.pending_permissions.is_empty() {
                                    emit(events, terminal)?;
                                    break;
                                }
                                pending_terminal = Some(terminal);
                            }
                        }
                        Some(StreamMessage::Rejected(status)) => {
                            stream.abort();
                            return Err(ProviderError::Transport(format!(
                                "the opencode event stream replied {status}"
                            )));
                        }
                        Some(StreamMessage::Ended(id)) => {
                            if id.is_some() {
                                last_event_id = id;
                            }
                            if pending_terminal.is_some() {
                                // A terminal waits on permission replies; the drop no longer matters.
                                stream_alive = false;
                                continue;
                            }
                            if reconnected {
                                emit(events, ProviderRuntimeEvent::TurnFailed {
                                    message: "the opencode event stream dropped".to_owned(),
                                })?;
                                break;
                            }
                            reconnected = true;
                            let (next, next_rx) =
                                Self::spawn_stream(base_url, last_event_id.clone());
                            stream.abort();
                            stream = next;
                            stream_rx = next_rx;
                        }
                        None => {
                            emit(events, ProviderRuntimeEvent::TurnFailed {
                                message: "the opencode event stream dropped".to_owned(),
                            })?;
                            break;
                        }
                    }
                }
                reply = reply_rx.recv() => {
                    if let Some(reply) = reply {
                        state.pending_permissions.retain(|id| *id != reply.request_id);
                        state
                            .pending_approvals
                            .retain(|(id, _)| *id != reply.request_id);
                        let path = format!("/session/{session_id}/permissions/{}", reply.request_id);
                        let _ = self
                            .post_json(base_url, &path, Self::permission_reply_body(reply.decision))
                            .await;
                        emit(events, ProviderRuntimeEvent::ApprovalResolved {
                            request_id: reply.request_id,
                            decision: reply.decision,
                        })?;
                        if let Some(terminal) = pending_terminal.take()
                            && state.pending_permissions.is_empty() {
                                emit(events, terminal)?;
                                break;
                            }
                    }
                }
                changed = interrupt.changed(), if !interrupt_watch_closed => {
                    if changed.is_err() {
                        interrupt_watch_closed = true;
                        continue;
                    }
                    if !*interrupt.borrow_and_update() {
                        continue;
                    }
                    let _ = self
                        .post_json(base_url, &format!("/session/{session_id}/abort"), json!({}))
                        .await;
                    emit(events, ProviderRuntimeEvent::TurnInterrupted)?;
                    break;
                }
                () = next_tick => {
                    // The grace period for pending permission replies expired.
                    match pending_terminal.take() {
                        Some(terminal) => emit(events, terminal)?,
                        None => emit(events, ProviderRuntimeEvent::TurnFailed {
                            message: "the opencode event stream dropped".to_owned(),
                        })?,
                    }
                    break;
                }
            }
        }
        stream.abort();
        self.forget_approvals(&request.thread_id, &mut state);
        Ok(())
    }
}

/// The mutable state one OpenCode turn walks through.
#[derive(Debug, Default)]
struct OpenCodeState {
    saw_part_delta: HashSet<String>,
    seen_text_parts: Vec<String>,
    started_tools: Vec<String>,
    pending_permissions: Vec<String>,
    pending_approvals: Vec<(String, tokio::task::JoinHandle<()>)>,
}

impl ProviderDriver for OpenCodeDriver {
    fn kind(&self) -> &'static str {
        "opencode"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let (base_url, mut process) = self.resolve_base_url(&events).await?;
        let Some(base_url) = base_url else {
            return Ok(());
        };
        let result = self
            .run_turn_inner(&base_url, &request, &events, interrupt)
            .await;
        if let Some(process) = process.as_mut() {
            process.shutdown(RESULT_EXIT_GRACE).await;
        }
        result
    }
}

/// Splits a `provider/model` slug on its first `/`, like `parseOpenCodeModelSlug`.
fn split_model_slug(slug: &str) -> Option<(&str, &str)> {
    let slug = slug.trim();
    let separator = slug.find('/')?;
    if separator == 0 || separator + 1 == slug.len() {
        return None;
    }
    Some((&slug[..separator], &slug[separator + 1..]))
}

/// Parses `opencode server listening on http://host:port` off a stdout line.
fn parse_listening_url(line: &str) -> Option<String> {
    let start = line.find("listening on ")? + "listening on ".len();
    let rest = line[start..].trim();
    let url = rest.split_whitespace().next()?;
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url.to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_joins_multiline_data_and_ignores_comments() {
        let mut parser = SseStreamParser::new();
        let events = parser.feed(
            b": keep-alive\n\ndata: {\"type\":\ndata: \"session.idle\"}\n\nevent: message\nid: 7\ndata: x\n\n",
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event, None);
        assert_eq!(events[0].data, "{\"type\":\n\"session.idle\"}");
        assert_eq!(events[1].event.as_deref(), Some("message"));
        assert_eq!(events[1].data, "x");
        assert_eq!(parser.last_event_id(), "7");
    }

    #[test]
    fn parser_tolerates_crlf_and_split_chunks() {
        let mut parser = SseStreamParser::new();
        assert!(parser.feed(b"data: hel").is_empty());
        let events = parser.feed(b"lo\r\n\r\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "hello");
        // A line split across chunks still dispatches on the blank line that follows it.
        let mut parser = SseStreamParser::new();
        assert!(parser.feed(b"data: a\r").is_empty());
        let events = parser.feed(b"\n\r\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "a");
        assert_eq!(parser.feed(b"data: b\n\n").len(), 1);
    }

    #[test]
    fn parser_dispatches_only_on_blank_lines() {
        let mut parser = SseStreamParser::new();
        assert!(parser.feed(b"data: one\ndata: two\n").is_empty());
        let events = parser.feed(b"\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "one\ntwo");
    }

    #[test]
    fn listening_url_is_parsed_off_the_server_line() {
        assert_eq!(
            parse_listening_url("opencode server listening on http://127.0.0.1:4096"),
            Some("http://127.0.0.1:4096".to_owned())
        );
        assert_eq!(parse_listening_url("other log line"), None);
        let addr: std::net::SocketAddr = "127.0.0.1:4096".parse().expect("valid socket address");
        assert_eq!(addr.port(), 4096);
    }

    #[test]
    fn a_provider_model_slug_splits_on_its_first_slash() {
        assert_eq!(
            split_model_slug("anthropic/claude-sonnet-4-6"),
            Some(("anthropic", "claude-sonnet-4-6"))
        );
        assert_eq!(split_model_slug("a/b/c"), Some(("a", "b/c")));
        assert_eq!(split_model_slug("bare-model"), None);
        assert_eq!(split_model_slug("/model"), None);
        assert_eq!(split_model_slug("provider/"), None);
        let mut request = ProviderTurnRequest {
            thread_id: "t".to_owned(),
            run_id: "r".to_owned(),
            provider_instance_id: "i".to_owned(),
            driver: "opencode".to_owned(),
            cwd: None,
            input_text: "hi".to_owned(),
            model: Some("anthropic/claude-sonnet-4-6".to_owned()),
            projection: serde_json::Map::new(),
            resume: None,
        };
        assert_eq!(
            OpenCodeDriver::prompt_body(&request)["model"],
            json!({"providerID": "anthropic", "modelID": "claude-sonnet-4-6"})
        );
        request.model = Some("space-bunny-free".to_owned());
        assert_eq!(
            OpenCodeDriver::prompt_body(&request)["model"],
            json!({"providerID": "opencode", "modelID": "space-bunny-free"})
        );
    }

    #[test]
    fn permission_replies_and_serve_args_follow_the_typescript() {
        assert_eq!(
            OpenCodeDriver::permission_reply_body(ApprovalDecision::Accept),
            json!({"response": "once"})
        );
        assert_eq!(
            OpenCodeDriver::permission_reply_body(ApprovalDecision::AcceptForSession),
            json!({"response": "always"})
        );
        assert_eq!(
            OpenCodeDriver::permission_reply_body(ApprovalDecision::Decline),
            json!({"response": "reject"})
        );
        let driver = OpenCodeDriver::new(
            OpenCodeDriverConfig {
                program: "opencode".to_owned(),
                args: vec!["--print-logs".to_owned()],
                env: Vec::new(),
                base_url: None,
            },
            ApprovalBroker::new(),
        );
        assert_eq!(driver.serve_args(), vec!["serve", "--print-logs"]);
    }

    #[test]
    fn an_event_of_another_session_never_touches_ours() {
        let other = json!({"type": "session.idle", "properties": {"sessionID": "ses_other"}});
        let ours = json!({"type": "session.idle", "properties": {"sessionID": "ses_1"}});
        let unattributed = json!({"type": "session.idle", "properties": {}});
        let v2 = json!({"type": "session.execution.failed", "data": {"sessionID": "ses_other"}});
        assert!(!OpenCodeDriver::event_belongs_to_session(&other, "ses_1"));
        assert!(!OpenCodeDriver::event_belongs_to_session(&v2, "ses_1"));
        assert!(OpenCodeDriver::event_belongs_to_session(&ours, "ses_1"));
        assert!(OpenCodeDriver::event_belongs_to_session(
            &unattributed,
            "ses_1"
        ));
    }
}
