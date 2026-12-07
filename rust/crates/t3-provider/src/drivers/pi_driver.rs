//! The `pi` driver: the Pi RPC NDJSON protocol (`get_state`, `prompt`, `abort`,
//! `extension_ui_response`) over [`crate::drivers::NdjsonProcess`], mapped onto T3 runtime
//! events.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::drivers::{ApprovalBroker, ApprovalDecision, NdjsonLine, NdjsonProcess, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// The Pi binary the TS adapter launches.
const DEFAULT_PROGRAM: &str = "pi";

/// How long [`NdjsonProcess::shutdown`] waits for the child after closing stdin.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// How long the driver waits for the `get_state` response before failing the turn.
const GET_STATE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the driver waits for `agent_end` after sending `abort` before killing the process
/// group (`ClaudeDriver`/`CodexDriver` use the same grace idea for their CLI interrupts).
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

/// How the turn ended on the Pi side.
enum TurnOutcome {
    /// `agent_end` arrived; `aborted` records whether the client interrupted.
    Settled {
        aborted: bool,
        stop_reason: Option<String>,
    },
    /// The stream ended before `agent_end`.
    Eof,
    /// The interrupt grace period ran out; the process group was killed.
    Interrupted,
}

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for PiDriverConfig {
    fn default() -> Self {
        Self {
            program: DEFAULT_PROGRAM.to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

impl PiDriverConfig {
    /// The arguments `packages/provider-pi/src/server/rpc.ts` builds: RPC mode, the session
    /// choice, then the configured launch arguments.
    fn launch_args(&self, resume: Option<&str>) -> Vec<String> {
        let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
        match resume {
            Some(session) => {
                args.push("--session".to_owned());
                args.push((*session).to_owned());
            }
            None => args.push("--no-session".to_owned()),
        }
        args.extend(self.args.iter().cloned());
        args
    }
}

/// An `extension_ui_request` the user must answer.
struct UiRequest {
    /// The broker key the decision arrives under.
    request_id: String,
    /// The Pi request id the reply names.
    rpc_id: String,
    /// The `method` the request used.
    method: String,
    /// The user's decision once the bridge task received it.
    decision: Arc<std::sync::Mutex<Option<ApprovalDecision>>>,
    /// Wakes the turn loop when `decision` lands.
    notify: Arc<tokio::sync::Notify>,
}

/// The mutable per-turn protocol state.
struct TurnState {
    /// The next Pi RPC request id (`t3-<n>`).
    next_request_id: u64,
    /// Whether the driver already sent `abort`.
    aborted: bool,
    /// Whether the `get_state` response arrived (session and turn announced).
    session_announced: bool,
    /// The open assistant message item.
    assistant_item: Option<String>,
    /// The open reasoning item.
    reasoning_item: Option<String>,
    /// The segment counter backing the item keys.
    segment: u32,
    /// The last assistant `message_end` stop reason.
    stop_reason: Option<String>,
    /// The interactive UI request awaiting its decision.
    ui_request: Option<UiRequest>,
}

impl TurnState {
    fn new() -> Self {
        Self {
            next_request_id: 1,
            aborted: false,
            session_announced: false,
            assistant_item: None,
            reasoning_item: None,
            segment: 0,
            stop_reason: None,
            ui_request: None,
        }
    }

    fn take_request_id(&mut self) -> String {
        let id = format!("t3-{}", self.next_request_id);
        self.next_request_id += 1;
        id
    }

    fn open_assistant(&mut self) -> String {
        self.reasoning_item = None;
        if self.assistant_item.is_none() {
            self.segment += 1;
            self.assistant_item = Some(format!("assistant-{}", self.segment));
        }
        self.assistant_item
            .clone()
            .unwrap_or_else(|| "assistant-0".to_owned())
    }

    fn open_reasoning(&mut self) -> String {
        self.assistant_item = None;
        if self.reasoning_item.is_none() {
            self.segment += 1;
            self.reasoning_item = Some(format!("reasoning-{}", self.segment));
        }
        self.reasoning_item
            .clone()
            .unwrap_or_else(|| "reasoning-0".to_owned())
    }

    fn close_items(&mut self) {
        self.assistant_item = None;
        self.reasoning_item = None;
    }
}

/// What [`PiDriver::handle_frame`] asks the turn loop to do next.
enum FrameAction {
    /// Keep reading frames.
    Continue,
    /// `agent_end` arrived; the turn is over.
    Settled,
    /// The `get_state` response arrived; prompt now.
    PromptNeeded,
}

/// The driver.
#[derive(Debug, Clone)]
pub struct PiDriver {
    config: PiDriverConfig,
    approvals: ApprovalBroker,
}

impl PiDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: PiDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &PiDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers interactive UI requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    /// Rejects launch inputs that would be parsed as Pi CLI flags (or that carry no value).
    fn validate_launch_inputs(request: &ProviderTurnRequest) -> Result<(), ProviderError> {
        for (name, value) in [
            ("model", request.model.as_deref()),
            ("resume", request.resume.as_deref()),
        ] {
            let Some(value) = value else { continue };
            if value.is_empty() {
                return Err(ProviderError::InvalidRequest(format!(
                    "the Pi turn request carries an empty {name}"
                )));
            }
            if value.starts_with('-') {
                return Err(ProviderError::InvalidRequest(format!(
                    "the Pi turn request {name} {value:?} looks like a CLI flag"
                )));
            }
        }
        Ok(())
    }

    fn resolve_program(&self) -> String {
        if self.config.program.trim().is_empty() {
            DEFAULT_PROGRAM.to_owned()
        } else {
            self.config.program.clone()
        }
    }
}

impl ProviderDriver for PiDriver {
    fn kind(&self) -> &'static str {
        "pi"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        // A `-`-prefixed or empty model/session would be parsed as a Pi flag, so reject before
        // anything is spawned.
        Self::validate_launch_inputs(&request)?;
        let args = self.config.launch_args(request.resume.as_deref());
        let (mut process, mut lines) = match NdjsonProcess::spawn(
            &self.resolve_program(),
            &args,
            request.cwd.as_deref().map(std::path::Path::new),
            &self.config.env,
        ) {
            Ok(pair) => pair,
            Err(error) => {
                let _ = emit(
                    &events,
                    ProviderRuntimeEvent::TurnFailed {
                        message: error.to_string(),
                    },
                );
                return Ok(());
            }
        };
        let result = self
            .run_protocol(request, &events, &mut process, &mut lines, interrupt)
            .await;
        // The driver always shuts the provider down before it returns, whatever the outcome.
        process.shutdown(SHUTDOWN_GRACE).await;
        result
    }
}

impl PiDriver {
    #[allow(clippy::too_many_lines)] // the turn protocol is one linear story; splitting hides the order
    async fn run_protocol(
        &self,
        request: ProviderTurnRequest,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        process: &mut NdjsonProcess,
        lines: &mut mpsc::UnboundedReceiver<NdjsonLine>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        // Announce the session as soon as `get_state` answers, then prompt.
        let get_state_id = "t3-0".to_owned();
        process
            .send(&json!({ "type": "get_state", "id": get_state_id }))
            .await?;
        let mut state = TurnState::new();
        state.next_request_id = 1;
        let mut interrupt_watch = interrupt.clone();
        let mut interrupt_open = true;
        let mut interrupt_deadline: Option<tokio::time::Instant> = None;
        let deadline = tokio::time::sleep(GET_STATE_TIMEOUT);
        tokio::pin!(deadline);
        let outcome = loop {
            // The wait future owns an `Arc` clone, so the handlers may mutate `state` freely.
            let ui_notify = state
                .ui_request
                .as_ref()
                .map(|ui_request| Arc::clone(&ui_request.notify));
            let tick_deadline = interrupt_deadline;
            let next_tick = async {
                match tick_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let ui_wait = async move {
                match ui_notify {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending::<()>().await,
                }
            };
            if interrupt_open
                && !state.aborted
                && state.session_announced
                && *interrupt_watch.borrow()
                && self.abort_turn(process, &mut state).await?
            {
                interrupt_deadline = Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
            }
            tokio::select! {
                line = lines.recv() => {
                    let Some(line) = line else {
                        break TurnOutcome::Eof;
                    };
                    let NdjsonLine::Json(frame) = line else {
                        continue;
                    };
                    match self.handle_frame(events, &frame, &mut state)? {
                        FrameAction::Continue => {}
                        FrameAction::Settled => break TurnOutcome::Settled {
                            aborted: state.aborted,
                            stop_reason: state.stop_reason.clone(),
                        },
                        FrameAction::PromptNeeded => {
                            self.send_prompt(process, &request, &mut state).await?;
                        }
                    }
                }
                changed = interrupt_watch.changed(), if !state.aborted && interrupt_open => {
                    if changed.is_err() {
                        // The sender is gone: no further interrupt, and certainly no cancel.
                        interrupt_open = false;
                        continue;
                    }
                    if !*interrupt_watch.borrow_and_update() {
                        continue;
                    }
                    if self.abort_turn(process, &mut state).await? {
                        interrupt_deadline = Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                    }
                }
                () = next_tick, if tick_deadline.is_some() => {
                    // Pi never answered the abort; kill the whole process group and end the turn.
                    process.signal_group(nix::sys::signal::Signal::SIGKILL);
                    break TurnOutcome::Interrupted;
                }
                () = &mut deadline, if !state.session_announced => {
                    let _ = emit(
                        events,
                        ProviderRuntimeEvent::TurnFailed {
                            message: "the Pi process did not answer get_state".to_owned(),
                        },
                    );
                    return Ok(());
                }
                () = ui_wait => {
                    let Some(ui_request) = state.ui_request.take() else {
                        continue;
                    };
                    let decision = ui_request
                        .decision
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    match decision {
                        Some(decision) => {
                            Self::answer_ui_request(events, process, &ui_request, decision)
                                .await?;
                        }
                        None => {
                            // The broker forgot the request; cancel it so Pi never hangs.
                            let _ = process
                                .send(&json!({
                                    "type": "extension_ui_response",
                                    "id": ui_request.rpc_id,
                                    "cancelled": true,
                                }))
                                .await;
                        }
                    }
                }
            }
        };

        match outcome {
            TurnOutcome::Settled {
                aborted,
                stop_reason,
            } => {
                if let Some(item_key) = state.assistant_item.take() {
                    emit(
                        events,
                        ProviderRuntimeEvent::AssistantCompleted { item_key },
                    )?;
                }
                if aborted {
                    emit(events, ProviderRuntimeEvent::TurnInterrupted)
                } else {
                    emit(
                        events,
                        ProviderRuntimeEvent::TurnCompleted {
                            stop_reason: stop_reason.unwrap_or_else(|| "end_turn".to_owned()),
                        },
                    )
                }
            }
            TurnOutcome::Eof if state.aborted => {
                emit(events, ProviderRuntimeEvent::TurnInterrupted)
            }
            TurnOutcome::Interrupted => emit(events, ProviderRuntimeEvent::TurnInterrupted),
            TurnOutcome::Eof => {
                let tail = process.stderr_tail().join("\n");
                let message = if tail.trim().is_empty() {
                    "the Pi process ended before agent_end".to_owned()
                } else {
                    tail
                };
                emit(events, ProviderRuntimeEvent::TurnFailed { message })
            }
        }
    }

    /// Answers one inbound Pi frame.
    fn handle_frame(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        frame: &Value,
        state: &mut TurnState,
    ) -> Result<FrameAction, ProviderError> {
        match frame
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "response" => {
                let command = frame
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if command == "get_state" && !state.session_announced {
                    let session_id = frame
                        .get("data")
                        .and_then(|data| data.get("sessionId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    state.session_announced = true;
                    emit(
                        events,
                        ProviderRuntimeEvent::SessionReady {
                            native_thread_id: session_id,
                        },
                    )?;
                    emit(
                        events,
                        ProviderRuntimeEvent::TurnStarted {
                            native_turn_id: "pi-turn:1".to_owned(),
                        },
                    )?;
                    return Ok(FrameAction::PromptNeeded);
                }
                Ok(FrameAction::Continue)
            }
            "extension_ui_request" => {
                let method = frame
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if matches!(method, "select" | "confirm" | "input" | "editor") {
                    self.register_ui_request(events, frame, state)?;
                }
                Ok(FrameAction::Continue)
            }
            "message_update" => {
                Self::map_message_update(events, frame, state);
                Ok(FrameAction::Continue)
            }
            "message_end" => {
                Self::map_message_end(events, frame, state);
                Ok(FrameAction::Continue)
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                Self::map_tool_execution(events, frame, state);
                Ok(FrameAction::Continue)
            }
            "agent_end" => Ok(FrameAction::Settled),
            _ => Ok(FrameAction::Continue),
        }
    }

    async fn send_prompt(
        &self,
        process: &mut NdjsonProcess,
        request: &ProviderTurnRequest,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        let id = state.take_request_id();
        // The adapter prompts with `streamingBehavior: "steer"` so a second message queues
        // instead of being rejected.
        process
            .send(&json!({
                "type": "prompt",
                "id": id,
                "message": request.input_text,
                "streamingBehavior": "steer",
            }))
            .await
    }

    /// Sends `abort` and cancels any pending UI request; returns `true` when `abort` went out,
    /// so the caller can arm the interrupt grace deadline.
    async fn abort_turn(
        &self,
        process: &mut NdjsonProcess,
        state: &mut TurnState,
    ) -> Result<bool, ProviderError> {
        if state.aborted {
            return Ok(false);
        }
        state.aborted = true;
        let abort_id = state.take_request_id();
        let _ = process
            .send(&json!({ "type": "abort", "id": abort_id }))
            .await;
        if let Some(ui_request) = state.ui_request.take() {
            let _ = process
                .send(&json!({
                    "type": "extension_ui_response",
                    "id": ui_request.rpc_id,
                    "cancelled": true,
                }))
                .await;
            self.approvals.forget(&ui_request.request_id);
        }
        Ok(true)
    }

    fn map_message_update(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        frame: &Value,
        state: &mut TurnState,
    ) {
        let event = frame.get("assistantMessageEvent");
        let kind = event
            .and_then(|event| event.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let delta = event
            .and_then(|event| event.get("delta"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text_delta" if !delta.is_empty() => {
                let item_key = state.open_assistant();
                let _ = emit(
                    events,
                    ProviderRuntimeEvent::AssistantDelta {
                        item_key,
                        text: delta.to_owned(),
                    },
                );
            }
            "thinking_delta" if !delta.is_empty() => {
                let item_key = state.open_reasoning();
                let _ = emit(
                    events,
                    ProviderRuntimeEvent::ReasoningDelta {
                        item_key,
                        text: delta.to_owned(),
                    },
                );
            }
            _ => {}
        }
    }

    fn map_message_end(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        frame: &Value,
        state: &mut TurnState,
    ) {
        let Some(message) = frame.get("message") else {
            return;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        if let Some(stop_reason) = message.get("stopReason").and_then(Value::as_str) {
            state.stop_reason = Some(stop_reason.to_owned());
        }
        if let Some(usage) = message.get("usage") {
            let _ = emit(
                events,
                ProviderRuntimeEvent::TokenUsage {
                    usage: usage.clone(),
                },
            );
        }
    }

    fn map_tool_execution(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        frame: &Value,
        state: &mut TurnState,
    ) {
        let item_key = frame
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned();
        match frame
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "tool_execution_start" => {
                state.close_items();
                let title = frame
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let input = frame.get("args").cloned().unwrap_or(Value::Null);
                let kind = match title.as_str() {
                    "bash" => Some("execute".to_owned()),
                    "edit" | "write" => Some("edit".to_owned()),
                    "read" => Some("read".to_owned()),
                    _ => None,
                };
                let _ = emit(
                    events,
                    ProviderRuntimeEvent::ToolCallStarted {
                        item_key,
                        title,
                        input,
                        kind,
                    },
                );
            }
            "tool_execution_end" => {
                state.close_items();
                // Pi omits `isError` on success, so only an explicit `true` means failure.
                let success = frame.get("isError").and_then(Value::as_bool) != Some(true);
                let output = frame.get("result").cloned().unwrap_or(Value::Null);
                let _ = emit(
                    events,
                    ProviderRuntimeEvent::ToolCallCompleted {
                        item_key,
                        output,
                        success,
                    },
                );
            }
            // `tool_execution_update` carries no T3 event yet.
            _ => {}
        }
    }

    fn register_ui_request(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        frame: &Value,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        let rpc_id = frame
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let title = frame
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| frame.get("message").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned();
        let request_id = format!("pi-{rpc_id}");
        let broker_receiver = self.approvals.register(&request_id);
        let decision: Arc<std::sync::Mutex<Option<ApprovalDecision>>> =
            Arc::new(std::sync::Mutex::new(None));
        let notify = Arc::new(tokio::sync::Notify::new());
        let task_decision = Arc::clone(&decision);
        let task_notify = Arc::clone(&notify);
        tokio::spawn(async move {
            let received = broker_receiver.await.ok();
            *task_decision
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = received;
            task_notify.notify_waiters();
        });
        emit(
            events,
            ProviderRuntimeEvent::ApprovalRequested {
                request_id: request_id.clone(),
                kind: method.clone(),
                title,
                detail: frame
                    .get("options")
                    .cloned()
                    .unwrap_or_else(|| frame.get("defaultValue").cloned().unwrap_or(Value::Null)),
            },
        )?;
        state.ui_request = Some(UiRequest {
            request_id,
            rpc_id,
            method,
            decision,
            notify,
        });
        Ok(())
    }

    async fn answer_ui_request(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        process: &mut NdjsonProcess,
        ui_request: &UiRequest,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        let reply = match decision {
            ApprovalDecision::Decline | ApprovalDecision::Cancel => json!({
                "type": "extension_ui_response",
                "id": ui_request.rpc_id,
                "cancelled": true,
            }),
            ApprovalDecision::Accept | ApprovalDecision::AcceptForSession
                if ui_request.method == "confirm" =>
            {
                json!({
                    "type": "extension_ui_response",
                    "id": ui_request.rpc_id,
                    "confirmed": true,
                })
            }
            _ => json!({
                "type": "extension_ui_response",
                "id": ui_request.rpc_id,
                "value": true,
            }),
        };
        process.send(&reply).await?;
        emit(
            events,
            ProviderRuntimeEvent::ApprovalResolved {
                request_id: ui_request.request_id.clone(),
                decision,
            },
        )
    }
}
