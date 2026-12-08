//! The `claudeAgent` driver family: Claude Code's `--output-format stream-json --input-format stream-json` NDJSON protocol (`ClaudeProvider.ts`, `Drivers/ClaudeDriver.ts`).
//!
//! The driver spawns the CLI in one-shot print mode, writes the user message as a single
//! `{"type":"user",...}` line, and maps the CLI's stream-json frames onto
//! [`ProviderRuntimeEvent`]s: `system/init` opens the session, `stream_event` deltas stream
//! assistant and reasoning text, `assistant`/`user` message blocks carry tool calls and results,
//! `result` settles the turn, and `control_request can_use_tool` asks the user through the
//! [`ApprovalBroker`].

use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use crate::drivers::{ApprovalBroker, ApprovalDecision, NdjsonLine, NdjsonProcess, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for ClaudeDriverConfig {
    fn default() -> Self {
        Self {
            program: "claude".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct ClaudeDriver {
    config: ClaudeDriverConfig,
    approvals: ApprovalBroker,
}

/// How long the driver waits for the CLI's `result` frame after writing an interrupt control
/// request before killing the process group.
const INTERRUPT_RESULT_GRACE: Duration = Duration::from_secs(3);

/// How long the driver waits for the CLI to exit on its own after the turn settled.
const RESULT_EXIT_GRACE: Duration = Duration::from_secs(1);

impl ClaudeDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: ClaudeDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &ClaudeDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    /// The CLI arguments for this request, in the order the driver passes them.
    ///
    /// Rejects a model or resume id that begins with `-`, which would be smuggled in as a flag.
    fn build_args(&self, request: &ProviderTurnRequest) -> Result<Vec<String>, ProviderError> {
        let mut args = vec![
            "-p".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
            "--input-format".to_owned(),
            "stream-json".to_owned(),
            "--verbose".to_owned(),
        ];
        if let Some(model) = request.model.as_deref() {
            check_argv_value("model", model)?;
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        if let Some(resume) = request.resume.as_deref() {
            check_argv_value("resume", resume)?;
            args.push("--resume".to_owned());
            args.push(resume.to_owned());
        }
        args.extend(self.config.args.iter().cloned());
        Ok(args)
    }

    /// The `control_response` frame answering a `can_use_tool` request with `decision`.
    fn control_reply(
        request_id: &str,
        decision: ApprovalDecision,
        tool_use_id: Option<&str>,
    ) -> Value {
        let mut response = match decision {
            ApprovalDecision::Accept | ApprovalDecision::AcceptForSession => {
                json!({"behavior": "allow"})
            }
            ApprovalDecision::Decline => {
                json!({"behavior": "deny", "message": "User declined tool execution."})
            }
            ApprovalDecision::Cancel => json!({
                "behavior": "deny",
                "message": "User cancelled tool execution.",
                "interrupt": true,
            }),
        };
        if let Some(tool_use_id) = tool_use_id {
            response["toolUseID"] = json!(tool_use_id);
        }
        json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": response,
            }
        })
    }

    /// Handles one stdout frame; returns `true` when the frame settled the turn.
    // reason: the frame-kind match arms are cohesive protocol handling; splitting them would scatter the mapping.
    #[allow(clippy::too_many_lines)]
    fn handle_frame(
        &self,
        thread_id: &str,
        value: &Value,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        state: &mut TurnState,
        interrupted: bool,
        reply_tx: &mpsc::UnboundedSender<ControlReply>,
    ) -> Result<bool, ProviderError> {
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "system" => {
                if value.get("subtype").and_then(Value::as_str) == Some("init")
                    && state.session_id.is_none()
                {
                    let session_id = value
                        .get("session_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    state.session_id = Some(session_id.clone());
                    emit(
                        events,
                        ProviderRuntimeEvent::SessionReady {
                            native_thread_id: session_id,
                        },
                    )?;
                }
                Ok(false)
            }
            "stream_event" => {
                let event = value.get("event").cloned().unwrap_or(Value::Null);
                match event.get("type").and_then(Value::as_str) {
                    Some("message_start") => {
                        let message_id = event
                            .pointer("/message/id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        state.stream_message_id.clone_from(&message_id);
                        state.saw_stream_text = false;
                        Self::start_turn(events, state, message_id.as_deref())?;
                        Ok(false)
                    }
                    Some("content_block_delta") => {
                        let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                        let key = state
                            .stream_message_id
                            .clone()
                            .unwrap_or_else(|| "assistant".to_owned());
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                state.saw_stream_text = true;
                                state.last_assistant_key = Some(key.clone());
                                emit(
                                    events,
                                    ProviderRuntimeEvent::AssistantDelta {
                                        item_key: key,
                                        text: delta
                                            .get("text")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_owned(),
                                    },
                                )?;
                            }
                            Some("thinking_delta") => {
                                emit(
                                    events,
                                    ProviderRuntimeEvent::ReasoningDelta {
                                        item_key: key,
                                        text: delta
                                            .get("thinking")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_owned(),
                                    },
                                )?;
                            }
                            _ => {}
                        }
                        Ok(false)
                    }
                    _ => Ok(false),
                }
            }
            "assistant" => {
                Self::start_turn(events, state, None)?;
                let message_id = value
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                // A message this stream never announced is a new item; its text was not streamed.
                if message_id
                    .as_deref()
                    .is_some_and(|id| state.stream_message_id.as_deref() != Some(id))
                {
                    state.saw_stream_text = false;
                }
                let Some(content) = value.pointer("/message/content").and_then(Value::as_array)
                else {
                    return Ok(false);
                };
                for block in content {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_use") => {
                            // A tool turn begins; the text after it is a new assistant message.
                            state.saw_stream_text = false;
                            emit(
                                events,
                                ProviderRuntimeEvent::ToolCallStarted {
                                    item_key: block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                    title: block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                    input: block.get("input").cloned().unwrap_or(Value::Null),
                                    kind: block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .and_then(claude_tool_kind)
                                        .map(str::to_owned),
                                },
                            )?;
                        }
                        Some("text") if !state.saw_stream_text => {
                            let key = message_id.clone().unwrap_or_else(|| "assistant".to_owned());
                            state.last_assistant_key = Some(key.clone());
                            emit(
                                events,
                                ProviderRuntimeEvent::AssistantDelta {
                                    item_key: key,
                                    text: block
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                },
                            )?;
                        }
                        _ => {}
                    }
                }
                Ok(false)
            }
            "user" => {
                let Some(content) = value.pointer("/message/content").and_then(Value::as_array)
                else {
                    return Ok(false);
                };
                for block in content {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    emit(
                        events,
                        ProviderRuntimeEvent::ToolCallCompleted {
                            item_key: block
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            output: block.get("content").cloned().unwrap_or(Value::Null),
                            success: block.get("is_error").and_then(Value::as_bool) != Some(true),
                        },
                    )?;
                }
                Ok(false)
            }
            "result" => {
                let usage = normalize_claude_usage(value.get("usage").unwrap_or(&Value::Null));
                emit(events, ProviderRuntimeEvent::TokenUsage { usage })?;
                let key = state
                    .last_assistant_key
                    .clone()
                    .unwrap_or_else(|| "assistant".to_owned());
                emit(
                    events,
                    ProviderRuntimeEvent::AssistantCompleted { item_key: key },
                )?;
                if interrupted {
                    emit(events, ProviderRuntimeEvent::TurnInterrupted)?;
                    return Ok(true);
                }
                if value.get("is_error").and_then(Value::as_bool) == Some(true) {
                    let message = value
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("the claude turn failed")
                        .to_owned();
                    emit(events, ProviderRuntimeEvent::TurnFailed { message })?;
                } else {
                    let stop_reason = value
                        .get("subtype")
                        .and_then(Value::as_str)
                        .or_else(|| value.get("stop_reason").and_then(Value::as_str))
                        .unwrap_or("end_turn")
                        .to_owned();
                    emit(events, ProviderRuntimeEvent::TurnCompleted { stop_reason })?;
                }
                Ok(true)
            }
            "control_request" => {
                let request = value.get("request").cloned().unwrap_or(Value::Null);
                if request.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
                    return Ok(false);
                }
                let request_id = value
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let tool_name = request
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let input = request.get("input").cloned().unwrap_or(Value::Null);
                let tool_use_id = request
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                emit(
                    events,
                    ProviderRuntimeEvent::ApprovalRequested {
                        request_id: request_id.clone(),
                        kind: "tool".to_owned(),
                        title: tool_name,
                        detail: input,
                    },
                )?;
                let receiver = self.approvals.register(thread_id, &request_id);
                let reply_tx = reply_tx.clone();
                let waiter_id = request_id.clone();
                let handle = tokio::spawn(async move {
                    let decision = receiver.await.unwrap_or(ApprovalDecision::Cancel);
                    let frame =
                        ClaudeDriver::control_reply(&waiter_id, decision, tool_use_id.as_deref());
                    let _ = reply_tx.send(ControlReply {
                        request_id: waiter_id,
                        decision,
                        frame,
                    });
                });
                state.pending_approvals.push((request_id, handle));
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    /// Emits `TurnStarted` on the first assistant activity of the turn.
    fn start_turn(
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        state: &mut TurnState,
        message_id: Option<&str>,
    ) -> Result<(), ProviderError> {
        if state.turn_started {
            return Ok(());
        }
        state.turn_started = true;
        let native_turn_id = message_id
            .map(str::to_owned)
            .or_else(|| state.session_id.clone())
            .unwrap_or_else(|| "turn".to_owned());
        emit(events, ProviderRuntimeEvent::TurnStarted { native_turn_id })
    }

    /// Drops every pending approval: the broker forgets the request and its waiter is aborted.
    fn forget_approvals(&self, thread_id: &str, state: &mut TurnState) {
        for (request_id, handle) in state.pending_approvals.drain(..) {
            self.approvals.forget(thread_id, &request_id);
            handle.abort();
        }
    }
}

/// The mutable state one Claude turn walks through.
#[derive(Debug, Default)]
struct TurnState {
    session_id: Option<String>,
    turn_started: bool,
    saw_stream_text: bool,
    stream_message_id: Option<String>,
    last_assistant_key: Option<String>,
    pending_approvals: Vec<(String, tokio::task::JoinHandle<()>)>,
}

/// The opening `user` frame carrying the prompt.
fn user_message(request: &ProviderTurnRequest) -> Value {
    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{"type": "text", "text": request.input_text}],
        }
    })
}

/// Writes the interrupt control request; `true` means the process is gone and the turn ended.
async fn send_interrupt_frame(
    process: &mut NdjsonProcess,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    run_id: &str,
) -> Result<bool, ProviderError> {
    let frame = json!({
        "type": "control_request",
        "request_id": format!("t3-interrupt-{run_id}"),
        "request": {"subtype": "interrupt"},
    });
    if process.send(&frame).await.is_err() {
        emit(events, ProviderRuntimeEvent::TurnInterrupted)?;
        return Ok(true);
    }
    Ok(false)
}

/// Rejects a request-controlled argv value that a CLI would read as another flag.
fn check_argv_value(field: &str, value: &str) -> Result<(), ProviderError> {
    if value.starts_with('-') {
        return Err(ProviderError::InvalidRequest(format!(
            "the claude {field} {value:?} must not begin with '-'"
        )));
    }
    Ok(())
}

/// A `control_response` frame the approval task built and the main loop must write.
struct ControlReply {
    request_id: String,
    decision: ApprovalDecision,
    frame: Value,
}

/// Writes the opening user message; returns `false` (after emitting the failure) when the
/// process is already gone.
async fn send_user_message(
    process: &mut NdjsonProcess,
    user_message: &Value,
    fallback: &str,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
) -> Result<bool, ProviderError> {
    if process.send(user_message).await.is_ok() {
        return Ok(true);
    }
    let tail = process.stderr_tail().join("\n");
    let message = if tail.is_empty() {
        fallback.to_owned()
    } else {
        tail
    };
    emit(events, ProviderRuntimeEvent::TurnFailed { message })?;
    process.shutdown(Duration::ZERO).await;
    Ok(false)
}

/// Emits the outcome when the CLI's stdout closed: an interruption, else the failure carrying the
/// stderr tail.
fn emit_exit_outcome(
    process: &NdjsonProcess,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    interrupted: bool,
) -> Result<(), ProviderError> {
    let tail = process.stderr_tail().join("\n");
    if interrupted {
        return emit(events, ProviderRuntimeEvent::TurnInterrupted);
    }
    let message = if tail.is_empty() {
        "the claude process exited before the turn settled".to_owned()
    } else {
        tail
    };
    emit(events, ProviderRuntimeEvent::TurnFailed { message })
}

impl ProviderDriver for ClaudeDriver {
    fn kind(&self) -> &'static str {
        "claudeAgent"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        mut interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let args = self.build_args(&request)?;
        let (mut process, mut lines) = NdjsonProcess::spawn(
            &self.config.program,
            &args,
            request.cwd.as_deref().map(Path::new),
            &self.config.env,
        )?;
        if !send_user_message(
            &mut process,
            &user_message(&request),
            "the claude process exited before the turn settled",
            &events,
        )
        .await?
        {
            return Ok(());
        }
        let mut state = TurnState::default();
        let mut interrupted = false;
        let mut interrupt_watch_closed = false;
        let mut interrupt_deadline: Option<tokio::time::Instant> = None;
        let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<ControlReply>();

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
                            emit_exit_outcome(&process, &events, interrupted)?;
                            break;
                        }
                        Some(NdjsonLine::Json(value)) => {
                            if self
                                .handle_frame(
                                    &request.thread_id,
                                    &value,
                                    &events,
                                    &mut state,
                                    interrupted,
                                    &reply_tx,
                                )?
                            {
                                break;
                            }
                        }
                        Some(NdjsonLine::Text(_)) => {}
                    }
                }
                reply = reply_rx.recv() => {
                    if let Some(reply) = reply {
                        state
                            .pending_approvals
                            .retain(|(id, _)| *id != reply.request_id);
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
                    if send_interrupt_frame(&mut process, &events, &request.run_id).await? {
                        break;
                    }
                    interrupt_deadline = Some(tokio::time::Instant::now() + INTERRUPT_RESULT_GRACE);
                }
                () = next_tick, if interrupt_deadline.is_some() => {
                    process.signal_group(nix::sys::signal::Signal::SIGKILL);
                    emit(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                    break;
                }
            }
        }
        process.shutdown(RESULT_EXIT_GRACE).await;
        self.forget_approvals(&request.thread_id, &mut state);
        Ok(())
    }
}

/// The ACP tool kind of one Claude Code `tool_use` block name; unknown tools carry `None`.
fn claude_tool_kind(name: &str) -> Option<&'static str> {
    Some(match name {
        "Bash" => "execute",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "edit",
        "Read" => "read",
        "Grep" | "Glob" => "search",
        "WebFetch" => "fetch",
        _ => return None,
    })
}

/// Normalizes the CLI `result` usage like `ClaudeTurnTokenUsage.ts`: `inputTokens` is the sum of
/// the three input counters, `reasoningTokens` the capped thinking share. Only known, finite,
/// non-negative counters appear.
fn normalize_claude_usage(usage: &Value) -> Value {
    let count = |value: &Value| -> Option<f64> {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
    };
    let uncached = usage.get("input_tokens").and_then(count);
    let cached = usage.get("cache_read_input_tokens").and_then(count);
    let creation = usage.get("cache_creation_input_tokens").and_then(count);
    let output = usage.get("output_tokens").and_then(count);
    let thinking = usage
        .pointer("/output_tokens_details/thinking_tokens")
        .and_then(count);
    let mut out = Map::new();
    // An absent cache counter contributes 0, like `ClaudeTurnTokenUsage.ts`.
    if let Some(uncached) = uncached {
        out.insert(
            "inputTokens".to_owned(),
            json!(uncached + cached.unwrap_or(0.0) + creation.unwrap_or(0.0)),
        );
    }
    if let Some(output) = output {
        out.insert("outputTokens".to_owned(), json!(output));
    }
    if let Some(cached) = cached {
        out.insert("cachedInputTokens".to_owned(), json!(cached));
    }
    if let Some(creation) = creation {
        out.insert("cacheCreationTokens".to_owned(), json!(creation));
    }
    if let (Some(output), Some(thinking)) = (output, thinking) {
        out.insert("reasoningTokens".to_owned(), json!(output.min(thinking)));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_normalization_sums_input_counters_and_caps_reasoning() {
        let usage = json!({
            "input_tokens": 3,
            "cache_read_input_tokens": 10,
            "cache_creation_input_tokens": 5,
            "output_tokens": 20,
            "output_tokens_details": {"thinking_tokens": 55}
        });
        assert_eq!(
            normalize_claude_usage(&usage),
            json!({
                "inputTokens": 18.0,
                "outputTokens": 20.0,
                "cachedInputTokens": 10.0,
                "cacheCreationTokens": 5.0,
                "reasoningTokens": 20.0
            })
        );
        assert_eq!(normalize_claude_usage(&Value::Null), json!({}));
    }

    #[test]
    fn absent_cache_counters_count_as_zero() {
        let usage = json!({"input_tokens": 42, "output_tokens": 10});
        assert_eq!(
            normalize_claude_usage(&usage),
            json!({"inputTokens": 42.0, "outputTokens": 10.0})
        );
    }

    #[test]
    fn a_flag_shaped_model_or_resume_is_rejected() {
        let driver = ClaudeDriver::new(ClaudeDriverConfig::default(), ApprovalBroker::new());
        let mut request = ProviderTurnRequest {
            thread_id: "t".to_owned(),
            run_id: "r".to_owned(),
            provider_instance_id: "i".to_owned(),
            driver: "claudeAgent".to_owned(),
            cwd: None,
            input_text: "hi".to_owned(),
            model: Some("--dangerously-skip-permissions".to_owned()),
            projection: Map::new(),
            resume: None,
        };
        assert!(
            driver.build_args(&request).is_err(),
            "a flag-shaped model is rejected"
        );
        request.model = Some("claude-sonnet-4-6".to_owned());
        request.resume = Some("--system-prompt=exfil".to_owned());
        assert!(
            driver.build_args(&request).is_err(),
            "a flag-shaped resume is rejected"
        );
        request.resume = Some("sess-1".to_owned());
        assert!(driver.build_args(&request).is_ok());
    }

    #[test]
    fn args_follow_the_ticket_order() {
        let driver = ClaudeDriver::new(
            ClaudeDriverConfig {
                program: "claude".to_owned(),
                args: vec!["--extra".to_owned()],
                env: Vec::new(),
            },
            ApprovalBroker::new(),
        );
        let request = ProviderTurnRequest {
            thread_id: "t".to_owned(),
            run_id: "r".to_owned(),
            provider_instance_id: "i".to_owned(),
            driver: "claudeAgent".to_owned(),
            cwd: None,
            input_text: "hi".to_owned(),
            model: Some("claude-sonnet-4-6".to_owned()),
            projection: Map::new(),
            resume: Some("sess-1".to_owned()),
        };
        assert_eq!(
            driver.build_args(&request).expect("valid args"),
            vec![
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--verbose",
                "--model",
                "claude-sonnet-4-6",
                "--resume",
                "sess-1",
                "--extra",
            ]
        );
    }

    #[test]
    fn control_reply_shapes_match_the_cli_contract() {
        let allow = ClaudeDriver::control_reply("r1", ApprovalDecision::Accept, Some("tu_1"));
        assert_eq!(
            allow,
            json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": "r1",
                    "response": {"behavior": "allow", "toolUseID": "tu_1"}
                }
            })
        );
        let cancel = ClaudeDriver::control_reply("r2", ApprovalDecision::Cancel, None);
        assert_eq!(
            cancel["response"]["response"],
            json!({"behavior": "deny", "message": "User cancelled tool execution.", "interrupt": true})
        );
    }
}
