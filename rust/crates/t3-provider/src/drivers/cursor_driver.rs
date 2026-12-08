//! The `cursor` driver ("Grok Build"): the `@cursor/sdk` worker protocol of
//! `packages/provider-cursor` (`CursorAgentSdkWorkerProtocol.ts`, `CursorAgentSdkWorker.ts`,
//! `CursorAgentSdkProcessRunner.ts`, `adapter.ts`).
//!
//! TS runs the SDK in a child worker (`t3 __cursor-sdk-worker`) that speaks newline-delimited JSON
//! on stdio. The driver spawns that worker, sends `open` (create or resume an agent), then `send`
//! (one run), and maps the worker's `delta` frames — the SDK's `InteractionUpdate`s — onto
//! [`ProviderRuntimeEvent`]s until `runDone` settles the run. An interrupt sends `cancel`; the
//! driver always ends with `close` and reaps the worker's process group. The SDK exposes no
//! interactive approval requests, so this driver never asks the broker.
//!
//! This module also owns [`BoundedNdjsonProcess`], the size-capped NDJSON child the Muse driver
//! shares.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, watch};

use crate::drivers::emit;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// The largest stdout line a bounded child may send (the MSP SDK's `DEFAULT_FRAME_LIMIT_BYTES`).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 10_485_760;

/// How much stderr a bounded child keeps for failure messages (`MAX_STDERR_CHARS`).
const MAX_STDERR_BYTES: usize = 8_192;

/// One stdout line of a [`BoundedNdjsonProcess`].
#[derive(Debug, Clone, PartialEq)]
pub enum BoundedLine {
    /// A line that parsed as JSON.
    Json(Value),
    /// A non-empty line that is not JSON (read lossily).
    Text(String),
    /// A line longer than the frame limit; it was discarded and its length is reported.
    Oversized(usize),
}

/// A child speaking newline-delimited JSON over stdio, leading its own process group, whose stdout
/// lines are capped at a frame limit so a runaway line cannot exhaust memory. Dropping it kills
/// the whole process group.
pub struct BoundedNdjsonProcess {
    child: Option<Child>,
    pid: Option<u32>,
    stdin: Option<ChildStdin>,
    reader: Option<tokio::task::JoinHandle<()>>,
    stderr: Option<tokio::task::JoinHandle<()>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
}

/// How to spawn a [`BoundedNdjsonProcess`].
#[derive(Debug, Clone, Default)]
pub struct BoundedSpawn<'a> {
    /// The executable.
    pub program: &'a str,
    /// Its arguments.
    pub args: &'a [String],
    /// The working directory, when set.
    pub cwd: Option<&'a Path>,
    /// Variables added to the inherited environment.
    pub env: &'a [(String, String)],
    /// Inherited variables removed (case-insensitively) before `env` applies.
    pub env_remove: &'a [&'a str],
    /// The stdout frame limit in bytes.
    pub max_frame_bytes: usize,
}

impl BoundedNdjsonProcess {
    /// Spawns the child with piped stdio in its own process group.
    pub fn spawn(
        spec: &BoundedSpawn<'_>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<BoundedLine>), ProviderError> {
        let program = spec.program;
        let mut command = Command::new(program);
        command
            .args(spec.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        if let Some(cwd) = spec.cwd {
            command.current_dir(cwd);
        }
        for (key, _) in std::env::vars_os() {
            let Some(key) = key.to_str() else { continue };
            if spec
                .env_remove
                .iter()
                .any(|removed| removed.eq_ignore_ascii_case(key))
            {
                command.env_remove(key);
            }
        }
        for (key, value) in spec.env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|error| ProviderError::Transport(format!("spawn {program}: {error}")))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Transport(format!("{program} has no stdout")))?;
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut stderr = BufReader::new(stderr);
                loop {
                    let chunk = match stderr.fill_buf().await {
                        Ok([]) | Err(_) => break,
                        Ok(chunk) => chunk.to_vec(),
                    };
                    stderr.consume(chunk.len());
                    let mut tail = tail
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    tail.extend_from_slice(&chunk);
                    if tail.len() > MAX_STDERR_BYTES {
                        let excess = tail.len() - MAX_STDERR_BYTES;
                        tail.drain(..excess);
                    }
                }
            })
        });
        let (lines_tx, lines_rx) = mpsc::unbounded_channel();
        let max = spec.max_frame_bytes.max(1);
        let reader = tokio::spawn(read_bounded_lines(stdout, max, lines_tx));
        Ok((
            Self {
                child: Some(child),
                pid,
                stdin,
                reader: Some(reader),
                stderr,
                stderr_tail,
            },
            lines_rx,
        ))
    }

    /// Writes `message` as one JSON line to the child's stdin.
    pub async fn send(&mut self, message: &Value) -> Result<(), ProviderError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| ProviderError::Transport("stdin is closed".to_owned()))?;
        let mut line = serde_json::to_vec(message)
            .map_err(|error| ProviderError::Transport(error.to_string()))?;
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .map_err(|error| ProviderError::Transport(format!("write: {error}")))?;
        stdin
            .flush()
            .await
            .map_err(|error| ProviderError::Transport(format!("flush: {error}")))
    }

    /// The child's pid while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The last stderr output (at most 8 KiB), trimmed.
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        let tail = self
            .stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&tail).trim().to_owned()
    }

    /// Waits up to `grace` for the stderr reader to reach EOF, so a crash message written just
    /// before stdout closed is not missed.
    pub async fn stderr_finished_within(&mut self, grace: Duration) {
        let Some(stderr) = self.stderr.as_mut() else {
            return;
        };
        let finished = tokio::time::timeout(grace, stderr).await;
        if matches!(finished, Ok(Ok(()))) {
            self.stderr = None;
        }
    }

    /// Sends `signal` to the child's whole process group.
    pub fn signal_group(&self, signal: nix::sys::signal::Signal) {
        if let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok()) {
            let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), signal);
        }
    }

    /// Waits up to `grace` for the child to exit and returns its exit code (`None` when it is
    /// still running or was killed by a signal).
    pub async fn exit_code_within(&mut self, grace: Duration) -> Option<i32> {
        let child = self.child.as_mut()?;
        let status = tokio::time::timeout(grace, child.wait()).await.ok()?.ok()?;
        status.code()
    }

    /// Closes stdin, waits up to `grace` for the child to exit, then kills its process group
    /// (the worker's own descendants included) and reaps it.
    pub async fn shutdown(&mut self, grace: Duration) {
        self.stdin = None;
        if let Some(mut child) = self.child.take()
            && tokio::time::timeout(grace, child.wait()).await.is_err()
        {
            self.signal_group(nix::sys::signal::Signal::SIGKILL);
            let _ = child.wait().await;
        }
        // The leader is gone, but a descendant may still hold the group.
        self.signal_group(nix::sys::signal::Signal::SIGKILL);
        self.pid = None;
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
    }
}

impl Drop for BoundedNdjsonProcess {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
        self.signal_group(nix::sys::signal::Signal::SIGKILL);
    }
}

/// Splits `stdout` into lines of at most `max` bytes. The first byte beyond the limit reports
/// [`BoundedLine::Oversized`] immediately; the rest of that line is skipped to its newline without
/// waiting for EOF. The sender closes at EOF.
async fn read_bounded_lines(
    stdout: tokio::process::ChildStdout,
    max: usize,
    lines: mpsc::UnboundedSender<BoundedLine>,
) {
    let mut stdout = BufReader::new(stdout);
    let mut line: Vec<u8> = Vec::new();
    let mut oversized: Option<usize> = None;
    loop {
        let (piece, newline) = match stdout.fill_buf().await {
            Ok([]) | Err(_) => break,
            Ok(buf) => match buf.iter().position(|byte| *byte == b'\n') {
                Some(at) => (buf[..at].to_vec(), true),
                None => (buf.to_vec(), false),
            },
        };
        stdout.consume(piece.len() + usize::from(newline));
        if let Some(length) = oversized.as_mut() {
            *length = length.saturating_add(piece.len());
        } else {
            let length = line.len().saturating_add(piece.len());
            if length > max {
                oversized = Some(length);
                line = Vec::new();
                if lines.send(BoundedLine::Oversized(length)).is_err() {
                    return;
                }
            } else {
                line.extend_from_slice(&piece);
            }
        }
        if newline
            && oversized.take().is_none()
            && let Some(next) = decode_line(&std::mem::take(&mut line))
            && lines.send(next).is_err()
        {
            return;
        }
    }
    if oversized.is_none()
        && let Some(last) = decode_line(&line)
    {
        let _ = lines.send(last);
    }
}

fn decode_line(bytes: &[u8]) -> Option<BoundedLine> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(
        serde_json::from_str::<Value>(text)
            .map_or_else(|_| BoundedLine::Text(text.to_owned()), BoundedLine::Json),
    )
}

// ---------------------------------------------------------------------------------------------
// Wire frames
// ---------------------------------------------------------------------------------------------

/// A worker-side failure (`SerializedRunnerFailure`): the operation and its error, with the
/// stack dropped so no worker internals reach the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorWorkerFailure {
    /// The runner operation that failed, for example `open` or `run.start`.
    pub method: String,
    /// The error's `name`, for example `ConfigurationError`.
    pub name: String,
    /// The error message.
    pub message: String,
    /// The SDK's error classification, when it gave one.
    pub sdk_error_kind: Option<String>,
}

impl CursorWorkerFailure {
    fn from_value(value: Option<&Value>) -> Self {
        let cause = value.and_then(|failure| failure.get("cause"));
        let text = |value: Option<&Value>, key: &str| {
            value
                .and_then(|value| value.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Self {
            method: text(value, "method").unwrap_or_default(),
            name: text(cause, "name").unwrap_or_else(|| "Error".to_owned()),
            message: text(cause, "message")
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| "Grok Build failed.".to_owned()),
            sdk_error_kind: text(cause, "sdkErrorKind"),
        }
    }

    /// The text shown to the user: the TS `CursorModelUnavailableError` wording for an uncoded
    /// model rejection, the SDK message otherwise.
    #[must_use]
    pub fn user_message(&self, model: Option<&str>) -> String {
        if self.sdk_error_kind.as_deref() == Some("ConfigurationError")
            && self.message.starts_with("Cannot use this model:")
            && let Some(model) = model
        {
            return format!(
                "Grok Build cannot run the model \"{model}\". Choose a model available in your Grok Build account, or use OpenCode for OpenRouter and other API-key models."
            );
        }
        self.message.clone()
    }
}

/// `RunResult.status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorRunStatus {
    /// The run finished.
    Finished,
    /// The run was cancelled.
    Cancelled,
    /// The run failed.
    Error,
    /// A status this driver does not know.
    Other(String),
}

/// A settled run (`SerializedRunResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct CursorRunResult {
    /// The run id.
    pub id: String,
    /// How the run ended.
    pub status: CursorRunStatus,
    /// The final assistant text, when the SDK reported it.
    pub result: Option<String>,
    /// The terminal error message, when the run failed.
    pub error_message: Option<String>,
    /// The cumulative usage, when the SDK reported it.
    pub usage: Option<Value>,
}

impl CursorRunResult {
    fn from_value(value: &Value) -> Self {
        let status = match value.get("status").and_then(Value::as_str) {
            Some("finished") => CursorRunStatus::Finished,
            Some("cancelled") => CursorRunStatus::Cancelled,
            Some("error") => CursorRunStatus::Error,
            other => CursorRunStatus::Other(other.unwrap_or_default().to_owned()),
        };
        Self {
            id: str_field(value, "id"),
            status,
            result: value
                .get("result")
                .and_then(Value::as_str)
                .map(str::to_owned),
            error_message: value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            usage: value.get("usage").cloned(),
        }
    }
}

/// Which lifecycle update a tool call frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorToolPhase {
    /// `tool-call-started`.
    Started,
    /// `partial-tool-call` (arguments still streaming).
    Partial,
    /// `tool-call-completed`.
    Completed,
}

/// `turn-ended` / `model-call-completed` usage: `inputTokens` already includes cache reads and
/// writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorUsage {
    /// Whole prompt tokens, cache included.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Prompt tokens read from cache.
    pub cache_read_tokens: u64,
    /// Prompt tokens written to cache.
    pub cache_write_tokens: u64,
    /// Reasoning tokens, when the model reports them.
    pub reasoning_tokens: Option<u64>,
}

impl CursorUsage {
    fn from_value(value: &Value) -> Option<Self> {
        let count = |key: &str| value.get(key).map(token_count);
        Some(Self {
            input_tokens: count("inputTokens")?,
            output_tokens: count("outputTokens")?,
            cache_read_tokens: count("cacheReadTokens").unwrap_or(0),
            cache_write_tokens: count("cacheWriteTokens").unwrap_or(0),
            reasoning_tokens: count("reasoningTokens"),
        })
    }

    /// `addCursorTurnUsage`.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        let reasoning_tokens = match (self.reasoning_tokens, other.reasoning_tokens) {
            (None, None) => None,
            (left, right) => Some(left.unwrap_or(0) + right.unwrap_or(0)),
        };
        Self {
            input_tokens: self.input_tokens + other.input_tokens,
            output_tokens: self.output_tokens + other.output_tokens,
            cache_read_tokens: self.cache_read_tokens + other.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens + other.cache_write_tokens,
            reasoning_tokens,
        }
    }

    /// The runtime usage object: Cursor's inputs already include the cache.
    #[must_use]
    pub fn to_value(self) -> Value {
        let mut usage = json!({
            "inputTokens": self.input_tokens,
            "outputTokens": self.output_tokens,
            "cachedInputTokens": self.cache_read_tokens,
            "cacheCreationTokens": self.cache_write_tokens,
        });
        if let Some(reasoning) = self.reasoning_tokens {
            usage["reasoningTokens"] = json!(reasoning);
        }
        usage
    }
}

/// One SDK `InteractionUpdate` the turn acts on.
#[derive(Debug, Clone, PartialEq)]
pub enum CursorUpdate {
    /// `text-delta`: assistant text.
    TextDelta(String),
    /// `thinking-delta`: reasoning text.
    ThinkingDelta(String),
    /// `thinking-completed`.
    ThinkingCompleted,
    /// `tool-call-started` / `partial-tool-call` / `tool-call-completed`.
    ToolCall {
        /// Which of the three.
        phase: CursorToolPhase,
        /// The SDK call id.
        call_id: String,
        /// The SDK `ToolCall` (`{type, args, result?}`).
        tool_call: Value,
    },
    /// `tool-call-delta`: a nested `task` (subagent) update.
    TaskDelta {
        /// The parent `task` call id.
        call_id: String,
        /// The nested update.
        task_update: Value,
    },
    /// `shell-tool-call-delta` / `shell-output-delta`: live command output.
    ShellOutput {
        /// The shell call id, when the frame names it.
        call_id: Option<String>,
        /// The output chunk.
        chunk: String,
    },
    /// `step-started`.
    StepStarted,
    /// `step-completed`.
    StepCompleted,
    /// `turn-ended`, with the turn's total usage when reported.
    TurnEnded(Option<CursorUsage>),
    /// `summary-completed` (context compaction).
    SummaryCompleted {
        /// The compaction failed.
        failed: bool,
    },
    /// Any update this driver does not project (`token-delta`, `user-message-appended`, ...).
    Other(String),
}

/// Parses one SDK `InteractionUpdate`.
#[must_use]
pub fn parse_cursor_update(update: &Value) -> CursorUpdate {
    let kind = update
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = || str_field(update, "text");
    let tool = |phase| CursorUpdate::ToolCall {
        phase,
        call_id: str_field(update, "callId"),
        tool_call: update.get("toolCall").cloned().unwrap_or(Value::Null),
    };
    match kind {
        "text-delta" => CursorUpdate::TextDelta(text()),
        "thinking-delta" => CursorUpdate::ThinkingDelta(text()),
        "thinking-completed" => CursorUpdate::ThinkingCompleted,
        "tool-call-started" => tool(CursorToolPhase::Started),
        "partial-tool-call" => tool(CursorToolPhase::Partial),
        "tool-call-completed" => tool(CursorToolPhase::Completed),
        "tool-call-delta" => CursorUpdate::TaskDelta {
            call_id: str_field(update, "callId"),
            task_update: update.get("taskUpdate").cloned().unwrap_or(Value::Null),
        },
        "shell-tool-call-delta" => CursorUpdate::ShellOutput {
            call_id: update
                .get("callId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            chunk: str_field(update, "content"),
        },
        "shell-output-delta" => {
            let event = update.get("event").unwrap_or(&Value::Null);
            let stream = event.get("case").and_then(Value::as_str);
            let chunk = if matches!(stream, Some("stdout" | "stderr")) {
                event
                    .pointer("/value/data")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            } else {
                String::new()
            };
            CursorUpdate::ShellOutput {
                call_id: event
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                chunk,
            }
        }
        "step-started" => CursorUpdate::StepStarted,
        "step-completed" => CursorUpdate::StepCompleted,
        "turn-ended" => {
            CursorUpdate::TurnEnded(update.get("usage").and_then(CursorUsage::from_value))
        }
        "summary-completed" => CursorUpdate::SummaryCompleted {
            failed: update.get("failed").and_then(Value::as_bool) == Some(true),
        },
        other => CursorUpdate::Other(other.to_owned()),
    }
}

/// One message the worker writes (`CursorWorkerMessage`).
#[derive(Debug, Clone, PartialEq)]
pub enum CursorFrame {
    /// The answer to request `id`.
    Response {
        /// The request id.
        id: u64,
        /// The payload, or the worker-side failure.
        result: Result<Value, CursorWorkerFailure>,
    },
    /// A streaming update of the run started by `send` request `send_id`.
    Delta {
        /// The `send` request id.
        send_id: u64,
        /// The parsed update.
        update: CursorUpdate,
    },
    /// A startup phase of the run (`launch`, `resume`, ...).
    StartupPhase {
        /// The `send` request id.
        send_id: u64,
        /// The phase.
        phase: String,
    },
    /// The run settled.
    RunDone {
        /// The `send` request id.
        send_id: u64,
        /// The run result, or the failure that stopped waiting on it.
        result: Result<CursorRunResult, CursorWorkerFailure>,
    },
    /// A frame this driver does not act on (`protocolLog`, `backgroundShell`, or malformed).
    Ignored(String),
}

/// Parses one worker stdout frame.
#[must_use]
pub fn parse_cursor_frame(frame: &Value) -> CursorFrame {
    let kind = frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = |key: &str| frame.get(key).and_then(Value::as_u64);
    let ok = frame.get("ok").and_then(Value::as_bool) == Some(true);
    match (kind, id("id"), id("sendId")) {
        ("response", Some(id), _) => CursorFrame::Response {
            id,
            result: if ok {
                Ok(frame.get("result").cloned().unwrap_or(Value::Null))
            } else {
                Err(CursorWorkerFailure::from_value(frame.get("error")))
            },
        },
        ("delta", _, Some(send_id)) => CursorFrame::Delta {
            send_id,
            update: parse_cursor_update(frame.get("update").unwrap_or(&Value::Null)),
        },
        ("startupPhase", _, Some(send_id)) => CursorFrame::StartupPhase {
            send_id,
            phase: str_field(frame, "phase"),
        },
        ("runDone", _, Some(send_id)) => CursorFrame::RunDone {
            send_id,
            result: if ok {
                Ok(CursorRunResult::from_value(
                    frame.get("result").unwrap_or(&Value::Null),
                ))
            } else {
                Err(CursorWorkerFailure::from_value(frame.get("error")))
            },
        },
        (other, _, _) => CursorFrame::Ignored(other.to_owned()),
    }
}

// ---------------------------------------------------------------------------------------------
// Projection
// ---------------------------------------------------------------------------------------------

/// The ACP tool kind of an SDK tool type; `None` projects a `dynamic_tool` (the TS adapter's
/// `command_execution` / `file_change` / `file_search` / `dynamic_tool` split).
#[must_use]
pub fn cursor_tool_kind(tool_type: &str) -> Option<&'static str> {
    match tool_type {
        "shell" => Some("execute"),
        "write" | "edit" | "generateImage" => Some("edit"),
        "delete" => Some("delete"),
        "read" => Some("read"),
        "glob" | "grep" | "ls" | "readLints" | "semSearch" => Some("search"),
        _ => None,
    }
}

/// `cursorToolName`: the SDK tool type, or `mcp__<server>__<tool>` for MCP calls.
#[must_use]
pub fn cursor_tool_name(tool_call: &Value) -> String {
    let tool_type = tool_call
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    if tool_type != "mcp" {
        return tool_type.to_owned();
    }
    let arg = |key: &str| tool_call.pointer(&format!("/args/{key}"))?.as_str();
    format!(
        "mcp__{}__{}",
        arg("providerIdentifier").unwrap_or("mcp"),
        arg("toolName").unwrap_or("unknown")
    )
}

/// `cursorToolFailed`: an error result, a shell exiting non-zero (the SDK reports it as success)
/// or an MCP result flagged `isError`.
#[must_use]
pub fn cursor_tool_failed(tool_call: &Value) -> bool {
    let status = tool_call.pointer("/result/status").and_then(Value::as_str);
    if status == Some("error") {
        return true;
    }
    if status != Some("success") {
        return false;
    }
    match tool_call.get("type").and_then(Value::as_str) {
        Some("shell") => tool_call
            .pointer("/result/value/exitCode")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0),
        Some("mcp") => {
            tool_call
                .pointer("/result/value/isError")
                .and_then(Value::as_bool)
                == Some(true)
        }
        _ => false,
    }
}

/// `cursorToolOutput`: the success value (MCP content flattened to text/image parts) or the error.
#[must_use]
pub fn cursor_tool_output(tool_call: &Value) -> Value {
    let Some(result) = tool_call.get("result") else {
        return Value::Null;
    };
    let success = result.get("status").and_then(Value::as_str) == Some("success");
    if !success {
        return result.get("error").cloned().unwrap_or(Value::Null);
    }
    let value = result.get("value").cloned().unwrap_or(Value::Null);
    if tool_call.get("type").and_then(Value::as_str) != Some("mcp") {
        return value;
    }
    let mut value = value;
    if let Some(content) = value.get("content").and_then(Value::as_array) {
        let parts: Vec<Value> = content
            .iter()
            .flat_map(|part| {
                let mut out = Vec::new();
                if let Some(text) = part.pointer("/text/text") {
                    out.push(json!({"type": "text", "text": text}));
                }
                if let Some(image) = part.get("image") {
                    out.push(json!({
                        "type": "image",
                        "mimeType": image.get("mimeType"),
                        "data": image.get("data"),
                    }));
                }
                out
            })
            .collect();
        value["content"] = Value::Array(parts);
    }
    value
}

/// `cursorTodoSteps` as runtime plan entries (`{content, status}`), cancelled and empty todos
/// dropped.
fn cursor_todo_entries(tool_call: &Value) -> Value {
    let todos = if tool_call.pointer("/result/status").and_then(Value::as_str) == Some("success") {
        tool_call.pointer("/result/value/todos")
    } else {
        tool_call.pointer("/args/todos")
    };
    let entries: Vec<Value> = todos
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|todo| {
            let content = todo.get("content").and_then(Value::as_str)?.trim();
            let status = todo.get("status").and_then(Value::as_str)?;
            if status == "cancelled" || content.is_empty() {
                return None;
            }
            let status = match status {
                "inProgress" => "in_progress",
                "completed" => "completed",
                _ => "pending",
            };
            Some(json!({"content": content, "status": status}))
        })
        .collect();
    Value::Array(entries)
}

/// After a turn ends, a retryable stream error can make the SDK resume from an older checkpoint
/// and fail even though the answer was delivered (`CURSOR_POST_TURN_RETRY_ERRORS`).
const POST_TURN_RETRY_ERRORS: [&str; 2] = [
    "Agent turn stopped after repeated resume attempts made no progress",
    "Connection failed repeatedly",
];

/// Cursor shell results can omit output; retain more streamed fallback than the persisted tail
/// (`MAX_CURSOR_STREAMED_OUTPUT_CHARS`, bounded here in UTF-8 bytes).
const MAX_CURSOR_STREAMED_OUTPUT_BYTES: usize = 256 * 1024;

/// Turns a run's `InteractionUpdate`s into runtime events: assistant and reasoning segments
/// (a new segment after any other activity, like `appendTextSegment`), tool calls, the todo plan,
/// subagent tasks and the summed `turn-ended` usage.
#[derive(Debug, Clone, Default)]
pub struct CursorTurnProjector {
    run_id: String,
    segment: u32,
    assistant: Option<String>,
    reasoning: Option<String>,
    tools: HashMap<String, Value>,
    tool_order: Vec<String>,
    shell_outputs: HashMap<String, String>,
    usage: Option<CursorUsage>,
    turn_ended: bool,
}

/// Keeps only the bounded tail of streamed shell output without splitting a UTF-8 character.
fn streamed_output_tail(output: &str) -> String {
    if output.len() <= MAX_CURSOR_STREAMED_OUTPUT_BYTES {
        return output.to_owned();
    }
    let mut start = output.len() - MAX_CURSOR_STREAMED_OUTPUT_BYTES;
    while !output.is_char_boundary(start) {
        start += 1;
    }
    output[start..].to_owned()
}

fn append_streamed_output(output: &mut String, chunk: &str) {
    output.push_str(chunk);
    // Trimming on every chunk would copy the whole tail each time, like the TS adapter.
    if output.len() > 2 * MAX_CURSOR_STREAMED_OUTPUT_BYTES {
        *output = streamed_output_tail(output);
    }
}

/// Whether a shell result carries no stdout/stderr text; streamed deltas are its fallback output.
fn shell_result_is_empty(tool_call: &Value) -> bool {
    if tool_call.get("type").and_then(Value::as_str) != Some("shell") {
        return false;
    }
    let Some(result) = tool_call.get("result") else {
        return true;
    };
    if result.get("status").and_then(Value::as_str) != Some("success") {
        return false;
    }
    let value = result.get("value").unwrap_or(&Value::Null);
    ["stdout", "stderr"].iter().all(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    })
}

fn cursor_completion_output(
    shell_outputs: &HashMap<String, String>,
    call_id: &str,
    tool_call: &Value,
) -> Value {
    let output = cursor_tool_output(tool_call);
    if shell_result_is_empty(tool_call)
        && let Some(streamed) = shell_outputs.get(call_id)
        && !streamed.is_empty()
    {
        return Value::String(streamed_output_tail(streamed));
    }
    output
}

/// How a run settled, after the projector closed its open items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorTurnOutcome {
    /// The run finished.
    Completed,
    /// The run was cancelled or the client interrupted it.
    Interrupted,
    /// The run failed.
    Failed(String),
}

impl CursorTurnProjector {
    /// A projector for the run `run_id` (item keys derive from it).
    #[must_use]
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_owned(),
            ..Self::default()
        }
    }

    /// The summed `turn-ended` usage so far.
    #[must_use]
    pub fn usage(&self) -> Option<CursorUsage> {
        self.usage
    }

    /// Appends live shell output to its call's bounded tail. Like TS, an unaddressed delta goes
    /// to the most recently started shell still open.
    fn record_shell_output(&mut self, call_id: Option<&str>, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        let call_id = call_id.map(str::to_owned).or_else(|| {
            self.tool_order.iter().rev().find_map(|call_id| {
                let tool_call = self.tools.get(call_id)?;
                (tool_call.get("type").and_then(Value::as_str) == Some("shell"))
                    .then(|| call_id.clone())
            })
        });
        let Some(call_id) = call_id else {
            return;
        };
        if !self.tools.contains_key(&call_id) {
            return;
        }
        let output = self.shell_outputs.entry(call_id).or_default();
        append_streamed_output(output, chunk);
    }

    fn close_assistant(&mut self, out: &mut Vec<ProviderRuntimeEvent>) {
        if let Some(item_key) = self.assistant.take() {
            out.push(ProviderRuntimeEvent::AssistantCompleted { item_key });
        }
    }

    fn close_text(&mut self, out: &mut Vec<ProviderRuntimeEvent>) {
        self.close_assistant(out);
        self.reasoning = None;
    }

    fn segment_key(&mut self, kind: &str) -> String {
        self.segment += 1;
        format!("{}:{kind}:{}", self.run_id, self.segment)
    }

    /// Applies one update; returns the events it produced, in order.
    pub fn apply(&mut self, update: &CursorUpdate) -> Vec<ProviderRuntimeEvent> {
        let mut out = Vec::new();
        match update {
            CursorUpdate::TextDelta(text) => {
                self.turn_ended = false;
                self.reasoning = None;
                let item_key = if let Some(key) = &self.assistant {
                    key.clone()
                } else {
                    let key = self.segment_key("assistant");
                    self.assistant = Some(key.clone());
                    key
                };
                out.push(ProviderRuntimeEvent::AssistantDelta {
                    item_key,
                    text: text.clone(),
                });
            }
            CursorUpdate::ThinkingDelta(text) => {
                self.turn_ended = false;
                self.close_assistant(&mut out);
                let item_key = if let Some(key) = &self.reasoning {
                    key.clone()
                } else {
                    let key = self.segment_key("reasoning");
                    self.reasoning = Some(key.clone());
                    key
                };
                out.push(ProviderRuntimeEvent::ReasoningDelta {
                    item_key,
                    text: text.clone(),
                });
            }
            CursorUpdate::ThinkingCompleted => self.reasoning = None,
            CursorUpdate::ToolCall {
                phase,
                call_id,
                tool_call,
            } => {
                if *phase != CursorToolPhase::Completed {
                    self.turn_ended = false;
                }
                self.close_text(&mut out);
                self.tool_update(*phase, call_id, tool_call, &mut out);
            }
            CursorUpdate::TaskDelta { .. } | CursorUpdate::StepStarted => self.turn_ended = false,
            CursorUpdate::StepCompleted => self.close_text(&mut out),
            CursorUpdate::TurnEnded(usage) => {
                self.turn_ended = true;
                self.close_text(&mut out);
                if let Some(usage) = usage {
                    let total = self.usage.map_or(*usage, |total| total.plus(*usage));
                    self.usage = Some(total);
                    out.push(ProviderRuntimeEvent::TokenUsage {
                        usage: total.to_value(),
                    });
                }
            }
            CursorUpdate::ShellOutput { call_id, chunk } => {
                self.record_shell_output(call_id.as_deref(), chunk);
            }
            CursorUpdate::SummaryCompleted { .. } | CursorUpdate::Other(_) => {}
        }
        out
    }

    fn tool_update(
        &mut self,
        phase: CursorToolPhase,
        call_id: &str,
        tool_call: &Value,
        out: &mut Vec<ProviderRuntimeEvent>,
    ) {
        let tool_type = tool_call
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let completed = phase == CursorToolPhase::Completed;
        if tool_type == "updateTodos" {
            out.push(ProviderRuntimeEvent::PlanUpdated {
                entries: cursor_todo_entries(tool_call),
            });
            return;
        }
        // A `task` (subagent) is announced once its arguments are complete.
        if tool_type == "task" && phase == CursorToolPhase::Partial {
            return;
        }
        if !self.tools.contains_key(call_id) {
            let input = if tool_type == "mcp" {
                tool_call
                    .pointer("/args/args")
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                tool_call.get("args").cloned().unwrap_or(Value::Null)
            };
            let title = if tool_type == "task" {
                tool_call
                    .pointer("/args/description")
                    .and_then(Value::as_str)
                    .filter(|description| !description.is_empty())
                    .map_or_else(|| cursor_tool_name(tool_call), str::to_owned)
            } else {
                cursor_tool_name(tool_call)
            };
            self.tool_order.push(call_id.to_owned());
            out.push(ProviderRuntimeEvent::ToolCallStarted {
                item_key: call_id.to_owned(),
                title,
                input,
                kind: cursor_tool_kind(tool_type).map(str::to_owned),
            });
        }
        if completed {
            let output = cursor_completion_output(&self.shell_outputs, call_id, tool_call);
            self.tools.remove(call_id);
            self.tool_order.retain(|open| open != call_id);
            out.push(ProviderRuntimeEvent::ToolCallCompleted {
                item_key: call_id.to_owned(),
                output,
                success: !cursor_tool_failed(tool_call),
            });
        } else {
            self.tools.insert(call_id.to_owned(), tool_call.clone());
        }
    }

    /// Settles the run: closes the open assistant message, completes every unfinished tool as
    /// failed (its outcome is unknown) and maps the result like `terminalStatus`.
    pub fn finish(
        &mut self,
        result: &Result<CursorRunResult, CursorWorkerFailure>,
        interrupted: bool,
        model: Option<&str>,
    ) -> (Vec<ProviderRuntimeEvent>, CursorTurnOutcome) {
        let mut out = Vec::new();
        self.close_text(&mut out);
        let mut open: Vec<(String, Value)> = self.tools.drain().collect();
        open.sort_by(|left, right| left.0.cmp(&right.0));
        for (item_key, tool_call) in open {
            let output = cursor_completion_output(&self.shell_outputs, &item_key, &tool_call);
            out.push(ProviderRuntimeEvent::ToolCallCompleted {
                item_key,
                output,
                success: false,
            });
        }
        self.tool_order.clear();
        let outcome = if interrupted {
            CursorTurnOutcome::Interrupted
        } else {
            match result {
                Err(failure) => CursorTurnOutcome::Failed(failure.user_message(model)),
                Ok(result) => match &result.status {
                    CursorRunStatus::Finished => CursorTurnOutcome::Completed,
                    CursorRunStatus::Cancelled => CursorTurnOutcome::Interrupted,
                    CursorRunStatus::Error
                        if self.turn_ended
                            && result.error_message.as_deref().is_some_and(|message| {
                                POST_TURN_RETRY_ERRORS.contains(&message)
                            }) =>
                    {
                        CursorTurnOutcome::Completed
                    }
                    CursorRunStatus::Error | CursorRunStatus::Other(_) => {
                        CursorTurnOutcome::Failed(
                            result
                                .error_message
                                .clone()
                                .filter(|message| !message.is_empty())
                                .unwrap_or_else(|| "Grok Build run failed.".to_owned()),
                        )
                    }
                },
            }
        };
        (out, outcome)
    }
}

// ---------------------------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------------------------

/// How to launch the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorDriverConfig {
    /// The executable that runs the worker.
    pub program: String,
    /// Its arguments (TS: `t3 __cursor-sdk-worker`).
    pub args: Vec<String>,
    /// Extra environment variables for the worker.
    pub env: Vec<(String, String)>,
    /// The Cursor API key the agent authenticates with, when configured.
    pub api_key: Option<String>,
    /// The stdout frame limit.
    pub max_frame_bytes: usize,
}

impl Default for CursorDriverConfig {
    fn default() -> Self {
        Self {
            program: "t3".to_owned(),
            args: vec!["__cursor-sdk-worker".to_owned()],
            env: Vec::new(),
            api_key: None,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }
}

/// How long `close` may take before the worker group is killed (`WORKER_CLOSE_TIMEOUT`).
const WORKER_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long an interrupt waits for `runDone` after `cancel`.
const CANCEL_WAIT: Duration = Duration::from_secs(3);
/// How long the driver waits for a dead worker's exit code.
const EXIT_CODE_WAIT: Duration = Duration::from_millis(500);
/// How long crash handling waits for the stderr pipe to drain before reading its tail.
pub(crate) const STDERR_FLUSH_WAIT: Duration = Duration::from_millis(200);

/// The driver.
#[derive(Debug, Clone, Default)]
pub struct CursorDriver {
    config: CursorDriverConfig,
}

/// The thread's runtime policy, read from the projection like the other drivers.
#[derive(Debug, Clone, Copy)]
struct CursorPolicy {
    full_access: bool,
    auto_review: bool,
    plan_mode: bool,
}

impl CursorPolicy {
    fn from_request(request: &ProviderTurnRequest) -> Self {
        let thread = request.projection.get("thread");
        let field = |key: &str| {
            thread
                .and_then(|thread| thread.get(key))
                .and_then(Value::as_str)
        };
        let runtime_mode = field("runtimeMode");
        Self {
            full_access: runtime_mode == Some("full-access"),
            auto_review: matches!(runtime_mode, Some("approval-required" | "auto")),
            plan_mode: field("interactionMode") == Some("plan"),
        }
    }

    fn mode(self) -> &'static str {
        if self.plan_mode { "plan" } else { "agent" }
    }
}

/// Where the run is in the worker protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Sending,
    Running,
}

impl CursorDriver {
    /// A driver that launches the worker per `config`.
    #[must_use]
    pub fn new(config: CursorDriverConfig) -> Self {
        Self { config }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &CursorDriverConfig {
        &self.config
    }

    /// `makeCursorAgentOptions` (non-Windows): model, name, mode, and the local runtime policy.
    #[must_use]
    pub fn agent_options(&self, request: &ProviderTurnRequest) -> Value {
        let policy = CursorPolicy::from_request(request);
        let sandbox_enabled = !policy.full_access;
        let loads_project = policy.full_access && !policy.auto_review && !sandbox_enabled;
        let mut setting_sources = vec!["project", "user", "team", "mdm", "plugins"];
        if !loads_project {
            setting_sources.retain(|source| *source != "project");
        }
        let mut local = Map::new();
        if let Some(cwd) = &request.cwd {
            local.insert("cwd".into(), json!(cwd));
        }
        local.insert("autoReview".into(), json!(policy.auto_review));
        local.insert("settingSources".into(), json!(setting_sources));
        local.insert(
            "sandboxOptions".into(),
            json!({ "enabled": sandbox_enabled }),
        );
        local.insert("enableAgentRetries".into(), json!(true));
        let mut options = Map::new();
        if let Some(model) = &request.model {
            options.insert("model".into(), json!({ "id": model }));
        }
        options.insert(
            "name".into(),
            json!(format!("T3 Code {}", request.thread_id)),
        );
        options.insert("mode".into(), json!(policy.mode()));
        if let Some(api_key) = &self.config.api_key {
            options.insert("apiKey".into(), json!(api_key));
        }
        options.insert("local".into(), Value::Object(local));
        Value::Object(options)
    }

    /// The `open` request: resume the thread's agent when it has one, else create one.
    #[must_use]
    pub fn open_frame(&self, id: u64, request: &ProviderTurnRequest) -> Value {
        let mut frame = json!({
            "id": id,
            "type": "open",
            "operation": if request.resume.is_some() { "resume" } else { "create" },
            "options": self.agent_options(request),
            "threadId": request.thread_id,
            "providerSessionId": request.run_id,
        });
        if let Some(agent_id) = &request.resume {
            frame["agentId"] = json!(agent_id);
        }
        if let Some(cwd) = &request.cwd {
            frame["storeCwd"] = json!(cwd);
        }
        frame
    }

    /// The `send` request starting the run on session `session_id`.
    #[must_use]
    pub fn send_frame(id: u64, session_id: u64, request: &ProviderTurnRequest) -> Value {
        let policy = CursorPolicy::from_request(request);
        let mut options = Map::new();
        if let Some(model) = &request.model {
            options.insert("model".into(), json!({ "id": model }));
        }
        options.insert("mode".into(), json!(policy.mode()));
        json!({
            "id": id,
            "type": "send",
            "sessionId": session_id,
            "message": request.input_text,
            "options": options,
        })
    }

    // reason: one worker event loop; its frame, interrupt and timer arms share the run state.
    #[allow(clippy::too_many_lines)]
    async fn drive(
        &self,
        process: &mut BoundedNdjsonProcess,
        lines: &mut mpsc::UnboundedReceiver<BoundedLine>,
        request: &ProviderTurnRequest,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        mut interrupt: watch::Receiver<bool>,
        next_id: &mut u64,
    ) -> Result<(), ProviderError> {
        let model = request.model.as_deref();
        let open_id = take_id(next_id);
        if process
            .send(&self.open_frame(open_id, request))
            .await
            .is_err()
        {
            return fail_on_exit(process, events, "open").await;
        }
        let send_id = take_id(next_id);
        let mut phase = Phase::Opening;
        let mut projector = CursorTurnProjector::new(&request.run_id);
        let mut interrupted = false;
        let mut interrupt_closed = false;
        let mut cancel_deadline: Option<tokio::time::Instant> = None;
        let mut turn_started = false;
        let mut buffered_events = Vec::new();
        let mut buffered_outcome: Option<CursorTurnOutcome> = None;
        loop {
            let deadline = async {
                match cancel_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                line = lines.recv() => {
                    let value = match line {
                        None => {
                            if interrupted {
                                return settle_interrupted(&mut projector, events, model);
                            }
                            let method = if phase == Phase::Opening { "open" } else { "run.wait" };
                            return fail_on_exit(process, events, method).await;
                        }
                        Some(BoundedLine::Oversized(length)) => {
                            return emit(events, ProviderRuntimeEvent::TurnFailed {
                                message: format!(
                                    "Grok Build sent a {length}-byte frame over the {}-byte limit.",
                                    self.config.max_frame_bytes
                                ),
                            });
                        }
                        Some(BoundedLine::Text(_)) => continue,
                        Some(BoundedLine::Json(value)) => value,
                    };
                    match parse_cursor_frame(&value) {
                        CursorFrame::Response { id, result } if id == open_id => match result {
                            Ok(opened) => {
                                let agent_id = str_field(&opened, "agentId");
                                emit(events, ProviderRuntimeEvent::SessionReady {
                                    native_thread_id: agent_id,
                                })?;
                                if interrupted {
                                    return emit(events, ProviderRuntimeEvent::TurnInterrupted);
                                }
                                if process.send(&Self::send_frame(send_id, open_id, request)).await.is_err() {
                                    return fail_on_exit(process, events, "run.start").await;
                                }
                                phase = Phase::Sending;
                            }
                            Err(failure) => {
                                return emit(events, ProviderRuntimeEvent::TurnFailed {
                                    message: failure.user_message(model),
                                });
                            }
                        },
                        CursorFrame::Response { id, result } if id == send_id => match result {
                            Ok(started) => {
                                let run_id = str_field(&started, "runId");
                                emit(events, ProviderRuntimeEvent::TurnStarted {
                                    native_turn_id: run_id,
                                })?;
                                turn_started = true;
                                for event in buffered_events.drain(..) {
                                    emit(events, event)?;
                                }
                                if let Some(outcome) = buffered_outcome.take() {
                                    return emit(events, outcome_event(outcome));
                                }
                                phase = Phase::Running;
                            }
                            Err(_) if interrupted => {
                                return emit(events, ProviderRuntimeEvent::TurnInterrupted);
                            }
                            Err(failure) => {
                                return emit(events, ProviderRuntimeEvent::TurnFailed {
                                    message: failure.user_message(model),
                                });
                            }
                        },
                        CursorFrame::Delta { send_id: id, update } if id == send_id => {
                            for event in projector.apply(&update) {
                                if turn_started {
                                    emit(events, event)?;
                                } else {
                                    buffered_events.push(event);
                                }
                            }
                        }
                        CursorFrame::RunDone { send_id: id, result } if id == send_id => {
                            let (closing, outcome) = projector.finish(&result, interrupted, model);
                            if turn_started {
                                for event in closing {
                                    emit(events, event)?;
                                }
                                return emit(events, outcome_event(outcome));
                            }
                            buffered_events.extend(closing);
                            buffered_outcome = Some(outcome);
                        }
                        _ => {}
                    }
                }
                changed = interrupt.changed(), if !interrupt_closed && !interrupted => {
                    if changed.is_err() {
                        interrupt_closed = true;
                        continue;
                    }
                    if !*interrupt.borrow_and_update() {
                        continue;
                    }
                    interrupted = true;
                    if phase == Phase::Opening {
                        // Nothing runs yet; `close` drops the half-open session.
                        return emit(events, ProviderRuntimeEvent::TurnInterrupted);
                    }
                    // The worker also cancels a run that is still starting.
                    let cancel = json!({"id": take_id(next_id), "type": "cancel", "sendId": send_id});
                    let _ = process.send(&cancel).await;
                    cancel_deadline = Some(tokio::time::Instant::now() + CANCEL_WAIT);
                }
                () = deadline => {
                    return settle_interrupted(&mut projector, events, model);
                }
            }
        }
    }
}

/// The next worker request id (TS numbers requests from 1).
fn take_id(next_id: &mut u64) -> u64 {
    let id = *next_id;
    *next_id += 1;
    id
}

/// Closes the projector's open items and reports the interruption.
fn settle_interrupted(
    projector: &mut CursorTurnProjector,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    model: Option<&str>,
) -> Result<(), ProviderError> {
    let cancelled = Ok(CursorRunResult {
        id: String::new(),
        status: CursorRunStatus::Cancelled,
        result: None,
        error_message: None,
        usage: None,
    });
    let (closing, _) = projector.finish(&cancelled, true, model);
    for event in closing {
        emit(events, event)?;
    }
    emit(events, ProviderRuntimeEvent::TurnInterrupted)
}

fn outcome_event(outcome: CursorTurnOutcome) -> ProviderRuntimeEvent {
    match outcome {
        CursorTurnOutcome::Completed => ProviderRuntimeEvent::TurnCompleted {
            stop_reason: "finished".to_owned(),
        },
        CursorTurnOutcome::Interrupted => ProviderRuntimeEvent::TurnInterrupted,
        CursorTurnOutcome::Failed(message) => ProviderRuntimeEvent::TurnFailed { message },
    }
}

/// `workerExitError`: the worker died before answering `method`.
async fn fail_on_exit(
    process: &mut BoundedNdjsonProcess,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    method: &str,
) -> Result<(), ProviderError> {
    let code = process.exit_code_within(EXIT_CODE_WAIT).await;
    process.stderr_finished_within(STDERR_FLUSH_WAIT).await;
    let mut message = match code {
        Some(code) => format!("Cursor SDK worker exited unexpectedly (code {code})."),
        None => "Cursor SDK worker exited unexpectedly.".to_owned(),
    };
    let tail = process.stderr_tail();
    if !tail.is_empty() {
        message.push('\n');
        message.push_str(&tail);
    }
    tracing::debug!(method, "cursor worker exited");
    emit(events, ProviderRuntimeEvent::TurnFailed { message })
}

impl ProviderDriver for CursorDriver {
    fn kind(&self) -> &'static str {
        "cursor"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let mut env = self.config.env.clone();
        env.push(("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()));
        let (mut process, mut lines) = BoundedNdjsonProcess::spawn(&BoundedSpawn {
            program: &self.config.program,
            args: &self.config.args,
            cwd: request.cwd.as_deref().map(Path::new),
            env: &env,
            env_remove: &[],
            max_frame_bytes: self.config.max_frame_bytes,
        })?;
        let mut next_id = 1;
        let outcome = self
            .drive(
                &mut process,
                &mut lines,
                &request,
                &events,
                interrupt,
                &mut next_id,
            )
            .await;
        // `close` closes every session and exits the worker; the group is killed after the grace.
        let close = json!({"id": take_id(&mut next_id), "type": "close"});
        let _ = process.send(&close).await;
        process.shutdown(WORKER_CLOSE_TIMEOUT).await;
        outcome
    }
}

/// A string field, empty when absent.
fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// `tokenCount`: a finite positive number truncated, else 0.
fn token_count(value: &Value) -> u64 {
    match value.as_f64() {
        Some(number) if number.is_finite() && number > 0.0 => {
            // reason: token counts are far below 2^53; truncation is the TS `Math.trunc`.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = number.trunc() as u64;
            count
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_frames_parse_like_the_typescript_protocol() {
        let response = parse_cursor_frame(
            &json!({"type":"response","id":1,"ok":true,"result":{"agentId":"agent-1"}}),
        );
        assert_eq!(
            response,
            CursorFrame::Response {
                id: 1,
                result: Ok(json!({"agentId":"agent-1"}))
            }
        );
        let failure = parse_cursor_frame(&json!({
            "type":"response","id":2,"ok":false,
            "error":{"method":"run.start","cause":{"name":"Error","message":"boom","stack":"secret"}}
        }));
        let CursorFrame::Response {
            result: Err(failure),
            ..
        } = failure
        else {
            panic!("expected a failed response");
        };
        assert_eq!(failure.method, "run.start");
        assert_eq!(failure.message, "boom");
        let done = parse_cursor_frame(&json!({
            "type":"runDone","sendId":2,"ok":true,
            "result":{"id":"run-1","status":"error","error":{"message":"Connection failed repeatedly"}}
        }));
        let CursorFrame::RunDone {
            result: Ok(result), ..
        } = done
        else {
            panic!("expected a run result");
        };
        assert_eq!(result.status, CursorRunStatus::Error);
        assert_eq!(
            parse_cursor_frame(&json!({"type":"protocolLog"})),
            CursorFrame::Ignored("protocolLog".to_owned())
        );
    }

    #[test]
    fn a_post_turn_retry_error_still_completes_the_turn() {
        let mut projector = CursorTurnProjector::new("run-1");
        projector.apply(&CursorUpdate::TurnEnded(None));
        let result = Ok(CursorRunResult {
            id: "run-1".to_owned(),
            status: CursorRunStatus::Error,
            result: None,
            error_message: Some("Connection failed repeatedly".to_owned()),
            usage: None,
        });
        assert_eq!(
            projector.finish(&result, false, None).1,
            CursorTurnOutcome::Completed
        );
        let mut fresh = CursorTurnProjector::new("run-2");
        assert!(matches!(
            fresh.finish(&result, false, None).1,
            CursorTurnOutcome::Failed(_)
        ));
    }

    #[test]
    fn tool_failures_follow_cursor_tool_failed() {
        assert!(cursor_tool_failed(
            &json!({"type":"shell","result":{"status":"success","value":{"exitCode":2}}})
        ));
        assert!(!cursor_tool_failed(
            &json!({"type":"shell","result":{"status":"success","value":{"exitCode":0}}})
        ));
        assert!(cursor_tool_failed(
            &json!({"type":"mcp","result":{"status":"success","value":{"isError":true,"content":[]}}})
        ));
        assert!(cursor_tool_failed(
            &json!({"type":"read","result":{"status":"error","error":"nope"}})
        ));
        assert_eq!(
            cursor_tool_name(
                &json!({"type":"mcp","args":{"providerIdentifier":"t3-code","toolName":"thread_list"}})
            ),
            "mcp__t3-code__thread_list"
        );
    }

    #[test]
    fn a_model_rejection_reads_like_the_typescript_error() {
        let failure = CursorWorkerFailure {
            method: "open".to_owned(),
            name: "ConfigurationError".to_owned(),
            message: "Cannot use this model: x".to_owned(),
            sdk_error_kind: Some("ConfigurationError".to_owned()),
        };
        assert!(
            failure
                .user_message(Some("grok-9"))
                .starts_with("Grok Build cannot run the model \"grok-9\"")
        );
    }
}
