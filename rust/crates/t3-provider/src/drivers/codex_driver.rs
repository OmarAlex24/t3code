//! The `codex` driver family: the `app-server` JSON-RPC wire, spoken over NDJSON on the child's
//! stdio (`packages/effect-codex-app-server/src/protocol.ts`, `CodexAdapterV2.ts`).
//!
//! The driver performs the `initialize` / `initialized` handshake, reads the config, opens or
//! resumes a thread (`thread/start` / `thread/resume`), names it, starts the turn
//! (`turn/start`), maps item and delta notifications onto [`ProviderRuntimeEvent`]s, answers the
//! server's approval requests through the [`ApprovalBroker`], and interrupts with `turn/interrupt`
//! under a bounded grace period. Codex speaks bare JSON-RPC: messages carry no `jsonrpc` version
//! field.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::drivers::{ApprovalBroker, ApprovalDecision, NdjsonLine, NdjsonProcess, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for CodexDriverConfig {
    fn default() -> Self {
        Self {
            program: "codex".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct CodexDriver {
    config: CodexDriverConfig,
    approvals: ApprovalBroker,
}

/// How long the driver waits for `turn/completed` after `turn/interrupt` before killing the
/// process group.
const INTERRUPT_GRACE: Duration = Duration::from_secs(3);

/// How long the driver waits for the server to exit on its own after the turn settled.
const RESULT_EXIT_GRACE: Duration = Duration::from_secs(1);

impl CodexDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: CodexDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &CodexDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers approval requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    /// The arguments passed to the `app-server` subcommand.
    fn build_args(&self) -> Vec<String> {
        let mut args = vec!["app-server".to_owned()];
        args.extend(self.config.args.iter().cloned());
        args
    }

    /// The `initialize` params the T3 Code client advertises.
    fn initialize_params() -> Value {
        json!({
            "capabilities": {
                "experimentalApi": true,
                "optOutNotificationMethods": ["turn/diff/updated"],
            },
            "clientInfo": {"name": "T3 Code", "title": "T3 Code", "version": "0.0.0"},
        })
    }

    /// The `config/read` params the adapter sends around the handshake.
    fn config_read_params(request: &ProviderTurnRequest) -> Value {
        let mut params = json!({"includeLayers": false});
        if let Some(cwd) = request.cwd.as_deref() {
            params["cwd"] = json!(cwd);
        }
        params
    }
}

/// What the driver is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the `initialize` response.
    Initializing,
    /// Waiting for the first `config/read` response.
    ReadingConfig,
    /// Waiting for the `thread/start` or `thread/resume` response.
    OpeningThread,
    /// Waiting for the `thread/name/set` response.
    NamingThread,
    /// Waiting for the second `config/read` response.
    ReadingConfigAgain,
    /// Waiting for the `turn/start` response.
    StartingTurn,
    /// The turn is running; notifications stream in.
    Running,
    /// `turn/interrupt` was sent; waiting for `turn/completed` under a grace period.
    Interrupting,
}

/// A server request answer the broker task produced and the main loop must write.
struct ServerReply {
    request_id: String,
    decision: ApprovalDecision,
    frame: Value,
}

/// How an approval request maps onto the [`ApprovalBroker`] and back onto the wire decision.
struct ApprovalRequest {
    request_id: String,
    kind: &'static str,
    title: String,
    detail: Value,
    legacy: bool,
}

impl ApprovalRequest {
    /// Recognizes the server's approval-request methods; returns `None` for other methods.
    fn from_method(method: &str, params: &Value, request_id: String) -> Option<Self> {
        let (kind, legacy) = match method {
            "item/commandExecution/requestApproval" => ("command", false),
            "item/fileChange/requestApproval" => ("file-change", false),
            "execCommandApproval" => ("command", true),
            "applyPatchApproval" => ("file-change", true),
            _ => return None,
        };
        let title = match kind {
            "command" => params
                .get("command")
                .and_then(|command| command.as_str().map(str::to_owned))
                .or_else(|| {
                    params
                        .get("command")
                        .and_then(Value::as_array)
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                })
                .unwrap_or_else(|| "command".to_owned()),
            _ => "file change".to_owned(),
        };
        Some(Self {
            request_id,
            kind,
            title,
            detail: params.clone(),
            legacy,
        })
    }

    /// The wire decision frame for `decision`, in the shape this method family expects.
    fn decision_frame(&self, id: &Value, decision: ApprovalDecision) -> Value {
        let result = if self.legacy {
            match decision {
                ApprovalDecision::Accept => json!({"decision": "approved"}),
                ApprovalDecision::AcceptForSession => {
                    json!({"decision": "approved_for_session"})
                }
                ApprovalDecision::Decline => json!({
                    "decision": {"denied": {"rejection": "User declined the request."}}
                }),
                ApprovalDecision::Cancel => json!({"decision": "abort"}),
            }
        } else {
            let wire = match decision {
                ApprovalDecision::Accept => "accept",
                ApprovalDecision::AcceptForSession => "acceptForSession",
                ApprovalDecision::Decline => "decline",
                ApprovalDecision::Cancel => "cancel",
            };
            json!({"decision": wire})
        };
        json!({"id": id, "result": result})
    }
}

impl ProviderDriver for CodexDriver {
    fn kind(&self) -> &'static str {
        "codex"
    }

    // reason: the handshake state machine is one cohesive protocol walk through a single select loop.
    #[allow(clippy::too_many_lines)]
    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        mut interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let (mut process, mut lines) = NdjsonProcess::spawn(
            &self.config.program,
            &self.build_args(),
            None,
            &self.config.env,
        )?;
        let mut next_id: u64 = 1;
        let mut phase = Phase::Initializing;
        let mut thread_id: Option<String> = None;
        let mut turn_id: Option<String> = None;
        let mut expected_id: Option<Value>;
        let mut interrupted = false;
        let mut interrupt_watch_closed = false;
        let mut interrupt_deadline: Option<tokio::time::Instant> = None;
        let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<ServerReply>();
        let mut pending_approvals: Vec<(String, tokio::task::JoinHandle<()>)> = Vec::new();

        let initialize_id = next_id;
        next_id += 1;
        expected_id = Some(json!(initialize_id));
        if process
            .send(&json!({
                "id": initialize_id,
                "method": "initialize",
                "params": Self::initialize_params(),
            }))
            .await
            .is_err()
        {
            let tail = process.stderr_tail().join("\n");
            let message = if tail.is_empty() {
                "the codex process exited before the turn settled".to_owned()
            } else {
                tail
            };
            emit(&events, ProviderRuntimeEvent::TurnFailed { message })?;
            process.shutdown(Duration::ZERO).await;
            return Ok(());
        }

        loop {
            let next_tick = async {
                match interrupt_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                line = lines.recv() => {
                    match line {
                        None => {
                            let tail = process.stderr_tail().join("\n");
                            let message = if tail.is_empty() {
                                "the codex process exited before the turn settled".to_owned()
                            } else {
                                tail
                            };
                            if interrupted {
                                emit(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                            } else {
                                emit(&events, ProviderRuntimeEvent::TurnFailed { message })?;
                            }
                            break;
                        }
                        Some(NdjsonLine::Json(value)) => {
                            if value.get("method").is_some() {
                                if value.get("id").is_some() {
                                    // Server request (approval or unknown): answer after registering.
                                    let method = value.get("method").and_then(Value::as_str).unwrap_or_default();
                                    let params = value.get("params").cloned().unwrap_or(Value::Null);
                                    let id = value.get("id").cloned().unwrap_or(Value::Null);
                                    let request_id = match id.as_str() {
                                        Some(text) => text.to_owned(),
                                        None => id.to_string(),
                                    };
                                    if let Some(approval) = ApprovalRequest::from_method(method, &params, request_id) {
                                        emit(&events, ProviderRuntimeEvent::ApprovalRequested {
                                            request_id: approval.request_id.clone(),
                                            kind: approval.kind.to_owned(),
                                            title: approval.title.clone(),
                                            detail: approval.detail.clone(),
                                        })?;
                                        let receiver = self.approvals.register(&request.thread_id, &approval.request_id);
                                        let reply_tx = reply_tx.clone();
                                        let reply_id = id.clone();
                                        let reply_request_id = approval.request_id.clone();
                                        let waiter_id = reply_request_id.clone();
                                        let handle = tokio::spawn(async move {
                                            let decision = receiver.await.unwrap_or(ApprovalDecision::Cancel);
                                            let frame = approval.decision_frame(&reply_id, decision);
                                            let _ = reply_tx.send(ServerReply {
                                                request_id: waiter_id,
                                                decision,
                                                frame,
                                            });
                                        });
                                        pending_approvals.push((reply_request_id, handle));
                                    } else {
                                        let frame = json!({
                                            "id": id,
                                            "error": {"code": -32601, "message": format!("unknown method {method}")}
                                        });
                                        let _ = process.send(&frame).await;
                                    }
                                } else {
                                    // Notification.
                                    let method = value.get("method").and_then(Value::as_str).unwrap_or_default();
                                    let params = value.get("params").cloned().unwrap_or(Value::Null);
                                    if Self::handle_notification(method, &params, &events, &mut turn_id, phase, &mut interrupted)? {
                                        break;
                                    }
                                }
                            } else if let Some(id) = value.get("id") {
                                // Response to one of our requests.
                                if Some(id) != expected_id.as_ref() {
                                    continue;
                                }
                                expected_id = None;
                                if let Some(error) = value.get("error") {
                                    let message = error
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("codex request failed")
                                        .to_owned();
                                    emit(&events, ProviderRuntimeEvent::TurnFailed { message })?;
                                    break;
                                }
                                let result = value.get("result").cloned().unwrap_or(Value::Null);
                                let next_phase = match phase {
                                    Phase::Initializing => {
                                        let _ = process.send(&json!({"method": "initialized"})).await;
                                        let config_id = next_id;
                                        next_id += 1;
                                        expected_id = Some(json!(config_id));
                                        if process
                                            .send(&json!({
                                                "id": config_id,
                                                "method": "config/read",
                                                "params": Self::config_read_params(&request),
                                            }))
                                            .await
                                            .is_err()
                                        {
                                            emit(&events, ProviderRuntimeEvent::TurnFailed {
                                                message: "the codex process exited".to_owned(),
                                            })?;
                                            break;
                                        }
                                        Phase::ReadingConfig
                                    }
                                    Phase::ReadingConfig => {
                                        let resume = request.resume.clone();
                                        let mut params = json!({});
                                        if let Some(cwd) = request.cwd.as_deref() {
                                            params["cwd"] = json!(cwd);
                                        }
                                        if let Some(model) = request.model.as_deref() {
                                            params["model"] = json!(model);
                                        }
                                        let (method, params) = match resume {
                                            Some(thread) => {
                                                params["threadId"] = json!(thread);
                                                ("thread/resume", params)
                                            }
                                            None => ("thread/start", params),
                                        };
                                        let thread_id_out = next_id;
                                        next_id += 1;
                                        expected_id = Some(json!(thread_id_out));
                                        if process
                                            .send(&json!({"id": thread_id_out, "method": method, "params": params}))
                                            .await
                                            .is_err()
                                        {
                                            emit(&events, ProviderRuntimeEvent::TurnFailed {
                                                message: "the codex process exited".to_owned(),
                                            })?;
                                            break;
                                        }
                                        Phase::OpeningThread
                                    }
                                    Phase::OpeningThread => {
                                        thread_id = result
                                            .pointer("/thread/id")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned);
                                        if let Some(thread) = thread_id.clone() {
                                            emit(&events, ProviderRuntimeEvent::SessionReady {
                                                native_thread_id: thread,
                                            })?;
                                        }
                                        let name_id = next_id;
                                        next_id += 1;
                                        expected_id = Some(json!(name_id));
                                        if process
                                            .send(&json!({
                                                "id": name_id,
                                                "method": "thread/name/set",
                                                "params": {
                                                    "name": format!("T3 Code run {}", request.run_id),
                                                    "threadId": thread_id.clone().unwrap_or_default(),
                                                }
                                            }))
                                            .await
                                            .is_err()
                                        {
                                            emit(&events, ProviderRuntimeEvent::TurnFailed {
                                                message: "the codex process exited".to_owned(),
                                            })?;
                                            break;
                                        }
                                        Phase::NamingThread
                                    }
                                    Phase::NamingThread => {
                                        let config_id = next_id;
                                        next_id += 1;
                                        expected_id = Some(json!(config_id));
                                        if process
                                            .send(&json!({
                                                "id": config_id,
                                                "method": "config/read",
                                                "params": Self::config_read_params(&request),
                                            }))
                                            .await
                                            .is_err()
                                        {
                                            emit(&events, ProviderRuntimeEvent::TurnFailed {
                                                message: "the codex process exited".to_owned(),
                                            })?;
                                            break;
                                        }
                                        Phase::ReadingConfigAgain
                                    }
                                    Phase::ReadingConfigAgain => {
                                        let mut params = json!({});
                                        if let Some(thread) = thread_id.clone() {
                                            params["threadId"] = json!(thread);
                                        }
                                        if let Some(cwd) = request.cwd.as_deref() {
                                            params["cwd"] = json!(cwd);
                                        }
                                        if let Some(model) = request.model.as_deref() {
                                            params["model"] = json!(model);
                                        }
                                        params["input"] = json!([{"type": "text", "text": request.input_text}]);
                                        let turn_start_id = next_id;
                                        next_id += 1;
                                        expected_id = Some(json!(turn_start_id));
                                        if process
                                            .send(&json!({
                                                "id": turn_start_id,
                                                "method": "turn/start",
                                                "params": params,
                                            }))
                                            .await
                                            .is_err()
                                        {
                                            emit(&events, ProviderRuntimeEvent::TurnFailed {
                                                message: "the codex process exited".to_owned(),
                                            })?;
                                            break;
                                        }
                                        Phase::StartingTurn
                                    }
                                    Phase::StartingTurn => {
                                        turn_id = result
                                            .pointer("/turn/id")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned);
                                        if let Some(turn) = turn_id.clone() {
                                            emit(&events, ProviderRuntimeEvent::TurnStarted {
                                                native_turn_id: turn,
                                            })?;
                                        }
                                        if interrupted {
                                            let frame = json!({
                                                "id": next_id,
                                                "method": "turn/interrupt",
                                                "params": {
                                                    "threadId": thread_id.clone().unwrap_or_default(),
                                                    "turnId": turn_id.clone().unwrap_or_default(),
                                                }
                                            });
                                            next_id += 1;
                                            expected_id = Some(json!(next_id - 1));
                                            interrupt_deadline =
                                                Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                                            if process.send(&frame).await.is_err() {
                                                emit(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                                                break;
                                            }
                                            Phase::Interrupting
                                        } else {
                                            Phase::Running
                                        }
                                    }
                                    Phase::Running => Phase::Running,
                                    Phase::Interrupting => {
                                        // turn/interrupt answered; wait for turn/completed under grace.
                                        interrupt_deadline =
                                            Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                                        Phase::Interrupting
                                    }
                                };
                                phase = next_phase;
                            }
                        }
                        Some(NdjsonLine::Text(_)) => {}
                    }
                }
                reply = reply_rx.recv() => {
                    if let Some(reply) = reply {
                        pending_approvals.retain(|(id, _)| *id != reply.request_id);
                        let _ = process.send(&reply.frame).await;
                        emit(&events, ProviderRuntimeEvent::ApprovalResolved {
                            request_id: reply.request_id,
                            decision: reply.decision,
                        })?;
                    }
                }
                changed = interrupt.changed(), if !interrupted && !interrupt_watch_closed => {
                    if changed.is_err() {
                        interrupt_watch_closed = true;
                        continue;
                    }
                    if !*interrupt.borrow_and_update() {
                        continue;
                    }
                    interrupted = true;
                    if phase == Phase::Running {
                        let frame = json!({
                            "id": next_id,
                            "method": "turn/interrupt",
                            "params": {
                                "threadId": thread_id.clone().unwrap_or_default(),
                                "turnId": turn_id.clone().unwrap_or_default(),
                            }
                        });
                        next_id += 1;
                        expected_id = Some(json!(next_id - 1));
                        phase = Phase::Interrupting;
                        if process.send(&frame).await.is_err() {
                            emit(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                            break;
                        }
                    }
                    // The handshake counts too: without a deadline an uninterruptible phase hangs.
                    if interrupt_deadline.is_none() {
                        interrupt_deadline = Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                    }
                }
                () = next_tick, if interrupt_deadline.is_some() => {
                    process.signal_group(nix::sys::signal::Signal::SIGKILL);
                    emit(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                    break;
                }
            }
        }
        process.shutdown(RESULT_EXIT_GRACE).await;
        for (request_id, handle) in pending_approvals {
            self.approvals.forget(&request.thread_id, &request_id);
            handle.abort();
        }
        Ok(())
    }
}

/// The output one completed item carries: the item type's own field, else `aggregatedOutput`.
fn item_output(item: &Value) -> Value {
    let field = match item.get("type").and_then(Value::as_str) {
        Some("fileChange") => Some("changes"),
        Some("mcpToolCall") => Some("result"),
        _ => None,
    };
    field
        .and_then(|field| item.get(field))
        .filter(|value| !value.is_null())
        .or_else(|| item.get("aggregatedOutput"))
        .cloned()
        .unwrap_or(Value::Null)
}

impl CodexDriver {
    /// Maps one notification onto runtime events; returns `true` when the notification settled
    /// the turn.
    // reason: the notification match arms are a cohesive one-to-one mapping of server notifications.
    #[allow(clippy::too_many_lines)]
    fn handle_notification(
        method: &str,
        params: &Value,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        turn_id: &mut Option<String>,
        phase: Phase,
        interrupted: &mut bool,
    ) -> Result<bool, ProviderError> {
        match method {
            "item/started" => {
                let item = params.get("item").cloned().unwrap_or(Value::Null);
                match item.get("type").and_then(Value::as_str) {
                    Some("commandExecution") => {
                        emit(
                            events,
                            ProviderRuntimeEvent::ToolCallStarted {
                                item_key: item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                title: item
                                    .get("command")
                                    .and_then(Value::as_str)
                                    .unwrap_or("command")
                                    .to_owned(),
                                input: json!({"command": item.get("command").cloned().unwrap_or(Value::Null)}),
                                kind: Some("execute".to_owned()),
                            },
                        )?;
                    }
                    Some("fileChange") => {
                        emit(
                            events,
                            ProviderRuntimeEvent::ToolCallStarted {
                                item_key: item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                title: "file change".to_owned(),
                                input: item.get("changes").cloned().unwrap_or(Value::Null),
                                kind: Some("edit".to_owned()),
                            },
                        )?;
                    }
                    Some("mcpToolCall") => {
                        emit(
                            events,
                            ProviderRuntimeEvent::ToolCallStarted {
                                item_key: item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                title: format!(
                                    "{}.{}",
                                    item.get("server")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default(),
                                    item.get("tool").and_then(Value::as_str).unwrap_or_default(),
                                ),
                                input: item.get("arguments").cloned().unwrap_or(Value::Null),
                                kind: None,
                            },
                        )?;
                    }
                    _ => {}
                }
            }
            "item/completed" => {
                let item = params.get("item").cloned().unwrap_or(Value::Null);
                let item_key = item
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match item.get("type").and_then(Value::as_str) {
                    Some("agentMessage") => {
                        emit(
                            events,
                            ProviderRuntimeEvent::AssistantCompleted { item_key },
                        )?;
                    }
                    Some("commandExecution" | "fileChange" | "mcpToolCall") => {
                        let status = item
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        emit(
                            events,
                            ProviderRuntimeEvent::ToolCallCompleted {
                                item_key,
                                output: item_output(&item),
                                success: !matches!(status, "failed" | "declined"),
                            },
                        )?;
                    }
                    _ => {}
                }
            }
            "item/agentMessage/delta" => {
                emit(
                    events,
                    ProviderRuntimeEvent::AssistantDelta {
                        item_key: params
                            .get("itemId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        text: params
                            .get("delta")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    },
                )?;
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                emit(
                    events,
                    ProviderRuntimeEvent::ReasoningDelta {
                        item_key: params
                            .get("itemId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        text: params
                            .get("delta")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    },
                )?;
            }
            "thread/tokenUsage/updated" => {
                emit(
                    events,
                    ProviderRuntimeEvent::TokenUsage {
                        usage: params.get("tokenUsage").cloned().unwrap_or(Value::Null),
                    },
                )?;
            }
            "turn/plan/updated" => {
                emit(
                    events,
                    ProviderRuntimeEvent::PlanUpdated {
                        entries: params.get("plan").cloned().unwrap_or(Value::Null),
                    },
                )?;
            }
            "turn/completed" => {
                let turn = params.get("turn").cloned().unwrap_or(Value::Null);
                if let Some(id) = turn.get("id").and_then(Value::as_str) {
                    *turn_id = Some(id.to_owned());
                }
                if phase == Phase::Interrupting || *interrupted {
                    emit(events, ProviderRuntimeEvent::TurnInterrupted)?;
                    return Ok(true);
                }
                match turn.get("status").and_then(Value::as_str) {
                    Some("failed") => {
                        let message = turn
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("the codex turn failed")
                            .to_owned();
                        emit(events, ProviderRuntimeEvent::TurnFailed { message })?;
                    }
                    Some("interrupted") => {
                        emit(events, ProviderRuntimeEvent::TurnInterrupted)?;
                    }
                    Some(other) => {
                        emit(
                            events,
                            ProviderRuntimeEvent::TurnCompleted {
                                stop_reason: other.to_owned(),
                            },
                        )?;
                    }
                    None => {
                        emit(
                            events,
                            ProviderRuntimeEvent::TurnCompleted {
                                stop_reason: "completed".to_owned(),
                            },
                        )?;
                    }
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_server_args_come_first() {
        let driver = CodexDriver::new(
            CodexDriverConfig {
                program: "codex".to_owned(),
                args: vec!["--log".to_owned()],
                env: Vec::new(),
            },
            ApprovalBroker::new(),
        );
        assert_eq!(driver.build_args(), vec!["app-server", "--log"]);
    }

    #[test]
    fn approval_requests_recognize_the_server_methods() {
        let params = json!({"command": "rm -rf /"});
        let approval = ApprovalRequest::from_method(
            "item/commandExecution/requestApproval",
            &params,
            "7".to_owned(),
        )
        .expect("command approval");
        assert_eq!(approval.request_id, "7");
        assert_eq!(approval.kind, "command");
        assert!(!approval.legacy);
        assert_eq!(
            approval.decision_frame(&json!(0), ApprovalDecision::Accept),
            json!({"id": 0, "result": {"decision": "accept"}})
        );
        assert_eq!(
            approval.decision_frame(&json!(0), ApprovalDecision::AcceptForSession),
            json!({"id": 0, "result": {"decision": "acceptForSession"}})
        );
        let legacy = ApprovalRequest::from_method("execCommandApproval", &params, "8".to_owned())
            .expect("legacy approval");
        assert!(legacy.legacy);
        assert_eq!(
            legacy.decision_frame(&json!(0), ApprovalDecision::AcceptForSession),
            json!({"id": 0, "result": {"decision": "approved_for_session"}})
        );
        assert!(ApprovalRequest::from_method("turn/completed", &params, "9".to_owned()).is_none());
    }
}
