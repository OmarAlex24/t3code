//! The `acpRegistry` driver family: the shared ACP turn protocol (`initialize` -> `session/new` or `session/load` -> `session/prompt`, `session/update` streaming, `session/request_permission`, `session/cancel`) over [`crate::acp::AcpConnection`], for the `antigravity`, `fx`, `kiro` and `acpRegistry` drivers.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::acp::{AcpError, AcpIncoming, AcpSession, PendingRequest};
use crate::drivers::{ApprovalBroker, ApprovalDecision, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How long an interrupt waits for the prompt response after `session/cancel`.
const CANCEL_WAIT: Duration = Duration::from_secs(5);

/// Which ACP agent family a config drives; each maps to its TS driver kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpAgentKind {
    /// `apps/server/src/provider/acp/AntigravityProtocol.ts`.
    Antigravity,
    /// `packages/provider-fx`.
    Fx,
    /// `packages/provider-kiro`.
    Kiro,
    /// `packages/provider-acp-registry` (also serves `Replay (dev)` over ACP).
    AcpRegistry,
}

impl AcpAgentKind {
    /// The TS `ProviderDriverKind` slug.
    #[must_use]
    pub fn driver_kind(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Fx => "fx",
            Self::Kiro => "kiro",
            Self::AcpRegistry => "acpRegistry",
        }
    }

    /// The executable the TS adapter launches when no binary path is configured.
    fn default_program(self) -> &'static str {
        match self {
            Self::Antigravity => "agy",
            Self::Fx => "fx",
            Self::Kiro => "kiro-cli",
            // The registry resolves its executable per catalog entry; there is no default.
            Self::AcpRegistry => "",
        }
    }

    /// The arguments the TS adapter always adds after the configured launch arguments.
    fn default_args(self) -> &'static [&'static str] {
        match self {
            Self::Antigravity | Self::Fx => &["acp"],
            Self::Kiro => &["acp", "--agent-engine=v3", "--auth-method=cli"],
            Self::AcpRegistry => &[],
        }
    }
}

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpDriverConfig {
    /// The agent family.
    pub agent: AcpAgentKind,
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for AcpDriverConfig {
    fn default() -> Self {
        Self {
            agent: AcpAgentKind::AcpRegistry,
            program: String::new(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The model `session/set_model` must select: the thread's model when the agent offers it
/// (`models.availableModels`) and it is not already current; `None` otherwise.
fn model_to_select(opened: &Value, wanted: Option<&str>) -> Option<String> {
    let wanted = wanted?;
    let models = opened.get("models")?;
    if models.get("currentModelId").and_then(Value::as_str) == Some(wanted) {
        return None;
    }
    let offered = models
        .get("availableModels")
        .and_then(Value::as_array)?
        .iter()
        .any(|model| model.get("modelId").and_then(Value::as_str) == Some(wanted));
    offered.then(|| wanted.to_owned())
}

impl AcpDriverConfig {
    /// A config that launches `kind` with the executable its TS adapter uses; the adapter's
    /// own default arguments are added at spawn time.
    #[must_use]
    pub fn for_agent(kind: AcpAgentKind) -> Self {
        Self {
            agent: kind,
            program: kind.default_program().to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct AcpDriver {
    config: AcpDriverConfig,
    approvals: ApprovalBroker,
}

impl AcpDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: AcpDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &AcpDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    /// The TS `Replay (dev)` instance advertises `{"itemIdentityVersion": 2}`; every other
    /// agent family advertises nothing.
    #[must_use]
    pub fn native_metadata(&self) -> Value {
        if self.config.agent == AcpAgentKind::AcpRegistry {
            json!({ "itemIdentityVersion": 2 })
        } else {
            json!({})
        }
    }
}

/// A `session/request_permission` the agent awaits an answer for.
struct PendingPermission {
    /// The broker key the decision arrives under.
    request_id: String,
    /// The agent's JSON-RPC request id to answer with.
    rpc_id: Value,
    /// The agent's offered options as `(optionId, kind)`.
    options: Vec<(String, String)>,
    /// The user's decision once the bridge task received it.
    decision: Arc<std::sync::Mutex<Option<ApprovalDecision>>>,
    /// Wakes the turn loop when `decision` lands.
    notify: Arc<tokio::sync::Notify>,
}

/// The mutable per-turn protocol state.
struct TurnState {
    /// The ACP session id every notification and cancel names.
    session_id: String,
    /// The open assistant message item, `None` between contiguous message segments.
    assistant_item: Option<String>,
    /// The open reasoning item, `None` between contiguous thought segments.
    reasoning_item: Option<String>,
    /// The segment counter backing the item keys.
    segment: u32,
    /// `true` once the interrupt sent `session/cancel`.
    interrupted: bool,
    /// The permission request awaiting its decision.
    permission: Option<PendingPermission>,
    /// The thread runs `full-access`: permissions are answered without asking (`clientPolicy.ts`).
    full_access: bool,
}

/// `selectAutoApprovedPermissionOption`: `allow_once`, else `allow_always`, else cancelled.
fn auto_approved_outcome(params: Option<&Value>) -> Value {
    let option_of_kind = |kind: &str| {
        params
            .and_then(|params| params.get("options"))
            .and_then(Value::as_array)
            .and_then(|options| {
                options
                    .iter()
                    .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            })
            .and_then(|option| option.get("optionId"))
            .cloned()
    };
    match option_of_kind("allow_once").or_else(|| option_of_kind("allow_always")) {
        Some(option_id) => json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// How the turn protocol ended.
enum Terminal {
    /// The prompt answered with a stop reason.
    Completed(String),
    /// The client interrupted the turn.
    Interrupted,
    /// The transport or the agent failed.
    Failed(String),
}

impl TurnState {
    fn new(session_id: String) -> Self {
        Self {
            session_id,
            assistant_item: None,
            reasoning_item: None,
            segment: 0,
            interrupted: false,
            permission: None,
            full_access: false,
        }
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

/// Maps an ACP transport failure onto the driver's error type.
fn transport(error: &AcpError) -> ProviderError {
    ProviderError::Transport(error.to_string())
}

impl ProviderDriver for AcpDriver {
    fn kind(&self) -> &str {
        self.config.agent.driver_kind()
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let program = if self.config.program.trim().is_empty() {
            self.config.agent.default_program()
        } else {
            self.config.program.as_str()
        };
        let mut args = self.config.args.clone();
        for arg in self.config.agent.default_args() {
            args.push((*arg).to_owned());
        }
        let cwd = request.cwd.as_deref().map(Path::new);
        let (connection, mut incoming) =
            match crate::acp::AcpConnection::spawn(program, &args, cwd, &self.config.env) {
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
        let mut session = AcpSession::new(connection);
        let result = self
            .run_protocol(request, &events, &mut session, &mut incoming, interrupt)
            .await;
        session.connection_mut().shutdown().await;
        result
    }
}

impl AcpDriver {
    #[allow(clippy::too_many_lines)] // the turn protocol is one linear story; splitting hides the order
    async fn run_protocol(
        &self,
        request: ProviderTurnRequest,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        session: &mut AcpSession,
        incoming: &mut mpsc::UnboundedReceiver<AcpIncoming>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        // `packages/provider-acp/src/server/AcpSessionRuntime.ts` sends protocol version 2 with
        // these default client capabilities.
        let initialize = session
            .connection()
            .request(
                "initialize",
                json!({
                    "protocolVersion": 2,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                        "session": { "notices": {}, "compaction": {} },
                    },
                }),
            )
            .await
            .map_err(|error| transport(&error))?;
        let load_session = initialize
            .get("agentCapabilities")
            .and_then(|capabilities| capabilities.get("loadSession"))
            .and_then(Value::as_bool)
            == Some(true);
        let cwd = request.cwd.clone().unwrap_or_default();
        let (session_id, opened) = match request.resume.as_deref() {
            Some(resume) if load_session => {
                let loaded = session
                    .connection()
                    .request(
                        "session/load",
                        json!({
                            "sessionId": resume,
                            "cwd": cwd,
                            "mcpServers": [],
                        }),
                    )
                    .await
                    .map_err(|error| transport(&error))?;
                (resume.to_owned(), loaded)
            }
            _ => {
                let created = session
                    .connection()
                    .request("session/new", json!({ "cwd": cwd, "mcpServers": [] }))
                    .await
                    .map_err(|error| transport(&error))?;
                let session_id = created
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        ProviderError::Transport("session/new has no sessionId".to_owned())
                    })?;
                (session_id, created)
            }
        };
        if let Some(model) = model_to_select(&opened, request.model.as_deref()) {
            session
                .connection()
                .request(
                    "session/set_model",
                    json!({ "sessionId": session_id, "modelId": model }),
                )
                .await
                .map_err(|error| transport(&error))?;
        }
        emit(
            events,
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: session_id.clone(),
            },
        )?;
        emit(
            events,
            ProviderRuntimeEvent::TurnStarted {
                // A resumed session runs several turns, so each run names its own turn.
                native_turn_id: format!("{session_id}:turn:{}", request.run_id),
            },
        )?;

        let mut prompt = session.connection().request(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": request.input_text }],
            }),
        );
        let mut state = TurnState::new(session_id);
        state.full_access = request
            .projection
            .get("thread")
            .and_then(|thread| thread.get("runtimeMode"))
            .and_then(Value::as_str)
            == Some("full-access");
        let mut interrupt_watch = interrupt.clone();
        // A dropped `watch::Sender` makes `changed()` resolve with `Err`; that is not an interrupt.
        let mut interrupt_open = true;
        let mut terminal: Option<Terminal> = None;

        while terminal.is_none() {
            if interrupt_open && !state.interrupted && *interrupt.borrow() {
                self.interrupt_turn(events, session, &mut state).await?;
                terminal = Some(
                    self.wait_after_cancel(events, session, &mut prompt, incoming, &mut state)
                        .await?,
                );
                break;
            }
            // The wait future owns an `Arc` clone, so the handlers may mutate `state` freely.
            let permission_notify = state
                .permission
                .as_ref()
                .map(|permission| Arc::clone(&permission.notify));
            let permission_wait = async move {
                match permission_notify {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                prompt_result = &mut prompt => {
                    // The agent sends its final `session/update` notifications before the
                    // prompt answer; drain whatever the reader already buffered so a `select!`
                    // that picks this arm first never drops them.
                    while let Ok(message) = incoming.try_recv() {
                        self.handle_incoming(events, session, message, &mut state).await?;
                    }
                    match prompt_result {
                        Ok(result) => {
                            let stop_reason = result
                                .get("stopReason")
                                .and_then(Value::as_str)
                                .unwrap_or("end_turn")
                                .to_owned();
                            terminal = Some(if state.interrupted {
                                Terminal::Interrupted
                            } else {
                                Terminal::Completed(stop_reason)
                            });
                        }
                        Err(AcpError::Closed) => {
                            terminal = Some(Terminal::Failed("the ACP connection closed".to_owned()));
                        }
                        Err(error) => {
                            terminal = Some(Terminal::Failed(error.to_string()));
                        }
                    }
                }
                message = incoming.recv() => {
                    if let Some(message) = message {
                        self.handle_incoming(events, session, message, &mut state).await?;
                    }
                }
                changed = interrupt_watch.changed(), if interrupt_open => {
                    if changed.is_err() {
                        // The sender is gone: no further interrupt, and certainly no cancel.
                        interrupt_open = false;
                        continue;
                    }
                    if !*interrupt_watch.borrow_and_update() {
                        continue;
                    }
                    self.interrupt_turn(events, session, &mut state).await?;
                    terminal = Some(
                        self.wait_after_cancel(events, session, &mut prompt, incoming, &mut state)
                            .await?,
                    );
                    break;
                }
                () = permission_wait => {
                    let Some(permission) = state.permission.take() else {
                        continue;
                    };
                    let decision = permission
                        .decision
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    match decision {
                        Some(decision) => {
                            Self::resolve_permission(events, session, permission, decision).await?;
                        }
                        None => {
                            // The broker forgot the request; answer cancelled so the agent never hangs.
                            let _ = session
                                .connection()
                                .respond(
                                    permission.rpc_id,
                                    json!({ "outcome": { "outcome": "cancelled" } }),
                                )
                                .await;
                        }
                    }
                }
            }
        }

        match terminal.unwrap_or(Terminal::Failed(
            "the turn ended without a response".to_owned(),
        )) {
            Terminal::Completed(stop_reason) => {
                if let Some(item_key) = state.assistant_item.take() {
                    emit(
                        events,
                        ProviderRuntimeEvent::AssistantCompleted { item_key },
                    )?;
                }
                emit(events, ProviderRuntimeEvent::TurnCompleted { stop_reason })
            }
            Terminal::Interrupted => emit(events, ProviderRuntimeEvent::TurnInterrupted),
            Terminal::Failed(message) => emit(events, ProviderRuntimeEvent::TurnFailed { message }),
        }
    }

    /// Answers one agent message: a `session/update` notification, a permission request, or a
    /// JSON-RPC error for any other agent-to-client request.
    async fn handle_incoming(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        session: &mut AcpSession,
        message: AcpIncoming,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        match message {
            AcpIncoming::Notification { method, params } if method == "session/update" => {
                Self::handle_session_update(events, params.as_ref(), state)
            }
            AcpIncoming::Notification { .. } => Ok(()),
            AcpIncoming::Request { id, method, params }
                if method == "session/request_permission" =>
            {
                if state.full_access {
                    let _ = session
                        .connection()
                        .respond(id, auto_approved_outcome(params.as_ref()))
                        .await;
                    return Ok(());
                }
                self.register_permission(events, id, params.as_ref(), state)
            }
            AcpIncoming::Request { id, .. } => {
                let _ = session
                    .connection()
                    .respond_error(id, -32601, "method not supported")
                    .await;
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_lines)] // the update kinds are one flat table
    fn handle_session_update(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        params: Option<&Value>,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        let update = params
            .and_then(Value::as_object)
            .and_then(|params| params.get("update"))
            .cloned()
            .unwrap_or(Value::Null);
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                let Some(text) = update
                    .get("content")
                    .and_then(|content| content.get("text"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                let item_key = state.open_assistant();
                emit(
                    events,
                    ProviderRuntimeEvent::AssistantDelta {
                        item_key,
                        text: text.to_owned(),
                    },
                )
            }
            "agent_thought_chunk" => {
                let Some(text) = update
                    .get("content")
                    .and_then(|content| content.get("text"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                let item_key = state.open_reasoning();
                emit(
                    events,
                    ProviderRuntimeEvent::ReasoningDelta {
                        item_key,
                        text: text.to_owned(),
                    },
                )
            }
            "tool_call" => {
                state.close_items();
                let item_key = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let title = update
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let input = update
                    .get("rawInput")
                    .cloned()
                    .unwrap_or_else(|| update.clone());
                emit(
                    events,
                    ProviderRuntimeEvent::ToolCallStarted {
                        item_key,
                        title,
                        input,
                        kind: update
                            .get("kind")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    },
                )
            }
            "tool_call_update" => {
                let status = update
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if status != "completed" && status != "failed" {
                    return Ok(());
                }
                state.close_items();
                let item_key = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let output = update
                    .get("rawOutput")
                    .cloned()
                    .or_else(|| update.get("content").cloned())
                    .unwrap_or(Value::Null);
                emit(
                    events,
                    ProviderRuntimeEvent::ToolCallCompleted {
                        item_key,
                        output,
                        success: status == "completed",
                    },
                )
            }
            "plan" => {
                state.close_items();
                let entries = update.get("entries").cloned().unwrap_or(Value::Null);
                emit(events, ProviderRuntimeEvent::PlanUpdated { entries })
            }
            "usage_update" => {
                let mut usage = update.as_object().cloned().unwrap_or_default();
                usage.remove("sessionUpdate");
                emit(
                    events,
                    ProviderRuntimeEvent::TokenUsage {
                        usage: Value::Object(usage),
                    },
                )
            }
            _ => Ok(()),
        }
    }

    fn register_permission(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        rpc_id: Value,
        params: Option<&Value>,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        let detail = params.cloned().unwrap_or(Value::Null);
        let request_id = rpc_id.to_string();
        let title = detail
            .get("toolCall")
            .and_then(|tool_call| tool_call.get("title"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let kind = detail
            .get("toolCall")
            .and_then(|tool_call| tool_call.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let request_kind = match kind {
            "execute" => "command",
            "edit" | "delete" | "move" => "file-change",
            "read" => "file-read",
            _ => "permission",
        };
        let options = detail
            .get("options")
            .and_then(Value::as_array)
            .map(|options| {
                options
                    .iter()
                    .filter_map(|option| {
                        let option_id = option.get("optionId").and_then(Value::as_str)?;
                        let kind = option.get("kind").and_then(Value::as_str)?;
                        Some((option_id.to_owned(), kind.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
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
                kind: request_kind.to_owned(),
                title,
                detail,
            },
        )?;
        state.permission = Some(PendingPermission {
            request_id,
            rpc_id,
            options,
            decision,
            notify,
        });
        Ok(())
    }

    async fn resolve_permission(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        session: &mut AcpSession,
        permission: PendingPermission,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        let result = match decision {
            ApprovalDecision::Cancel => json!({ "outcome": { "outcome": "cancelled" } }),
            other => {
                let kinds: &[&str] = match other {
                    ApprovalDecision::Accept => &["allow_once"],
                    ApprovalDecision::AcceptForSession => &["allow_always"],
                    ApprovalDecision::Decline => &["reject_once", "reject_always"],
                    ApprovalDecision::Cancel => &[],
                };
                let option_id = kinds.iter().find_map(|kind| {
                    permission
                        .options
                        .iter()
                        .find(|(_, option_kind)| option_kind == kind)
                        .map(|(option_id, _)| option_id.clone())
                });
                match option_id {
                    Some(option_id) => {
                        json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
                    }
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                }
            }
        };
        let _ = session
            .connection()
            .respond(permission.rpc_id, result)
            .await;
        emit(
            events,
            ProviderRuntimeEvent::ApprovalResolved {
                request_id: permission.request_id.clone(),
                decision,
            },
        )
    }

    /// Sends the `session/cancel` notification, then cancels any pending permission.
    async fn interrupt_turn(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        session: &mut AcpSession,
        state: &mut TurnState,
    ) -> Result<(), ProviderError> {
        // `session/cancel` goes first, like `AcpSessionRuntime.ts`: the agent then answers the
        // prompt `cancelled` once its pending permission is answered.
        let _ = session.cancel(&state.session_id).await;
        if let Some(permission) = state.permission.take() {
            let _ = session
                .connection()
                .respond(
                    permission.rpc_id,
                    json!({ "outcome": { "outcome": "cancelled" } }),
                )
                .await;
            self.approvals.forget(&permission.request_id);
            emit(
                events,
                ProviderRuntimeEvent::ApprovalResolved {
                    request_id: permission.request_id,
                    decision: ApprovalDecision::Cancel,
                },
            )?;
        }
        state.interrupted = true;
        Ok(())
    }

    /// After `session/cancel`, waits at most [`CANCEL_WAIT`] for the prompt response while
    /// draining `session/update` notifications; new permission requests are cancelled at once.
    async fn wait_after_cancel(
        &self,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        session: &mut AcpSession,
        prompt: &mut PendingRequest,
        incoming: &mut mpsc::UnboundedReceiver<AcpIncoming>,
        state: &mut TurnState,
    ) -> Result<Terminal, ProviderError> {
        let deadline = tokio::time::sleep(CANCEL_WAIT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                prompt_result = &mut *prompt => {
                    return Ok(match prompt_result {
                        Ok(_) => Terminal::Interrupted,
                        Err(AcpError::Closed) => {
                            Terminal::Failed("the ACP connection closed".to_owned())
                        }
                        Err(error) => Terminal::Failed(error.to_string()),
                    });
                }
                message = incoming.recv() => {
                    match message {
                        Some(AcpIncoming::Request { id, method, .. })
                            if method == "session/request_permission" => {
                                let _ = session
                                    .connection()
                                    .respond(
                                        id,
                                        json!({ "outcome": { "outcome": "cancelled" } }),
                                    )
                                    .await;
                            }
                        Some(AcpIncoming::Request { id, .. }) => {
                            let _ = session
                                .connection()
                                .respond_error(id, -32601, "method not supported")
                                .await;
                        }
                        Some(AcpIncoming::Notification { method, params })
                            if method == "session/update" => {
                                Self::handle_session_update(events, params.as_ref(), state)?;
                            }
                        _ => {}
                    }
                }
                () = &mut deadline => return Ok(Terminal::Interrupted),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_to_select_picks_an_offered_model_that_is_not_current() {
        let opened = serde_json::json!({ "models": {
            "currentModelId": "showcase",
            "availableModels": [{ "modelId": "showcase" }, { "modelId": "approval" }],
        }});
        assert_eq!(
            super::model_to_select(&opened, Some("approval")),
            Some("approval".to_owned())
        );
        assert_eq!(
            super::model_to_select(&opened, Some("showcase")),
            None,
            "case already current"
        );
        assert_eq!(
            super::model_to_select(&opened, Some("unknown")),
            None,
            "case not offered"
        );
        assert_eq!(super::model_to_select(&opened, None), None, "case no model");
        assert_eq!(
            super::model_to_select(&serde_json::json!({}), Some("approval")),
            None,
            "case the agent reports no models"
        );
    }

    #[test]
    fn for_agent_uses_the_ts_defaults() {
        let kiro = AcpDriverConfig::for_agent(AcpAgentKind::Kiro);
        assert_eq!(kiro.program, "kiro-cli");
        assert_eq!(
            kiro.args,
            Vec::<String>::new(),
            "the driver adds the default args at spawn time"
        );
        let broker = ApprovalBroker::new();
        let driver = AcpDriver::new(kiro, broker);
        let mut args = driver.config().args.clone();
        args.extend(
            AcpAgentKind::Kiro
                .default_args()
                .iter()
                .map(|arg| (*arg).to_owned()),
        );
        assert_eq!(
            args,
            vec![
                "acp".to_owned(),
                "--agent-engine=v3".to_owned(),
                "--auth-method=cli".to_owned()
            ]
        );
    }

    #[test]
    fn native_metadata_marks_only_the_registry() {
        let broker = ApprovalBroker::new();
        let registry = AcpDriver::new(
            AcpDriverConfig {
                agent: AcpAgentKind::AcpRegistry,
                ..AcpDriverConfig::default()
            },
            broker.clone(),
        );
        assert_eq!(
            registry.native_metadata(),
            json!({ "itemIdentityVersion": 2 })
        );
        let fx = AcpDriver::new(AcpDriverConfig::for_agent(AcpAgentKind::Fx), broker);
        assert_eq!(fx.native_metadata(), json!({}));
    }
}
