//! The `muse` driver: Muse Code's MSP protocol (`packages/provider-muse`: `sdk.ts`, `protocol.ts`,
//! `adapter.ts`, `itemPresentation.ts`; framing from `@muse-code/sdk`'s `Connection`).
//!
//! MSP is JSON-RPC 2.0 over newline-delimited JSON on a `muse serve` child's stdio, with a
//! 10 MiB frame limit. The driver spawns `muse [launch args] serve --trust-workspace
//! [--disable-sandbox]`, sends `initialize` (checking `schema.version == 1`) and the `initialized`
//! notification, opens the session with `session/start` (a client-minted UUIDv7 session id) or
//! `session/resume` + `session/setApprovalMode`, selects the model with `session/setModel` when it
//! changed, and starts the turn with `turn/start`, whose `commandId` is the turn id. Mutations are
//! MSP *commands*: they carry a fresh `commandId`, and only `turn/start` retries on `overloaded` /
//! `backpressured`. `item/*`, `turn/completed`, `session/tokenUsage`, `session/todoListChanged`
//! and `approval/*` notifications of this session and turn become [`ProviderRuntimeEvent`]s;
//! approvals go through the [`ApprovalBroker`] and back as `approval/decide`. An interrupt sends
//! `turn/interrupt` and waits for `turn/completed`.

use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::drivers::cursor_driver::{
    BoundedLine, BoundedNdjsonProcess, BoundedSpawn, DEFAULT_MAX_FRAME_BYTES, STDERR_FLUSH_WAIT,
};
use crate::drivers::{ApprovalBroker, ApprovalDecision, emit};
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How long `initialize` may take (`startupTimeoutMs`).
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long any other request may take (`requestTimeoutMs`).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `muse serve` may take to exit after stdin closes (`shutdownTimeoutMs`).
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// `turn/start` attempts on a retryable rejection (`Connection.command` `maxAttempts`).
const TURN_START_ATTEMPTS: u32 = 3;

// ---------------------------------------------------------------------------------------------
// Wire frames
// ---------------------------------------------------------------------------------------------

/// An MSP error response (`MspError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuseRpcError {
    /// The JSON-RPC error code.
    pub code: i64,
    /// The error message.
    pub message: String,
    /// `data.kind`, `unknown` when absent.
    pub kind: String,
}

impl MuseRpcError {
    /// `overloaded` / `backpressured`: nothing was admitted, so the command may be retried.
    #[must_use]
    pub fn retryable_nothing_admitted(&self) -> bool {
        (self.code == -32001 && self.kind == "overloaded")
            || (self.code == -32031 && self.kind == "backpressured")
    }
}

/// One MSP line from the host.
#[derive(Debug, Clone, PartialEq)]
pub enum MuseFrame {
    /// The answer to a client request.
    Response {
        /// The request id.
        id: Value,
        /// The result, or the server's error.
        result: Result<Value, MuseRpcError>,
    },
    /// A notification.
    Notification {
        /// The method, for example `item/delta`.
        method: String,
        /// Its params (an object, `{}` when absent).
        params: Value,
    },
    /// A request the host makes of the client.
    ServerRequest {
        /// The request id the reply must echo.
        id: Value,
        /// The method, for example `approval/request`.
        method: String,
        /// Its params.
        params: Value,
    },
    /// A line that is not a JSON-RPC 2.0 message.
    Invalid(String),
}

/// Parses one MSP line.
#[must_use]
pub fn parse_muse_frame(frame: &Value) -> MuseFrame {
    if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return MuseFrame::Invalid("not a JSON-RPC 2.0 frame".to_owned());
    }
    let id = frame
        .get("id")
        .filter(|id| id.is_string() || id.is_i64() || id.is_u64());
    let params = frame.get("params").cloned().unwrap_or_else(|| json!({}));
    match (frame.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => MuseFrame::ServerRequest {
            id: id.clone(),
            method: method.to_owned(),
            params,
        },
        (Some(method), None) => MuseFrame::Notification {
            method: method.to_owned(),
            params,
        },
        (None, Some(id)) => {
            let result = match frame.get("error") {
                Some(error) => Err(MuseRpcError {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    kind: error
                        .pointer("/data/kind")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned(),
                }),
                None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
            };
            MuseFrame::Response {
                id: id.clone(),
                result,
            }
        }
        (None, None) => {
            MuseFrame::Invalid("a JSON-RPC frame with neither method nor id".to_owned())
        }
    }
}

/// A fresh UUIDv7 (`createUuidV7Mint`): 48 bits of epoch milliseconds, version 7, variant 10,
/// the rest random.
#[must_use]
pub fn mint_uuid_v7() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().take(6).enumerate() {
        // reason: the shift keeps one byte of the 48-bit timestamp.
        #[allow(clippy::cast_possible_truncation)]
        let value = (millis >> (8 * (5 - index))) as u8;
        *byte = value;
    }
    let random = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(millis);
        hasher.finish().to_le_bytes()
    };
    bytes[6..14].copy_from_slice(&random(1));
    bytes[14..16].copy_from_slice(&random(2)[..2]);
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    bytes[8] = 0x80 | (bytes[8] & 0x3f);
    let hex = bytes
        .iter()
        .fold(String::with_capacity(32), |mut hex, byte| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

// ---------------------------------------------------------------------------------------------
// Approvals
// ---------------------------------------------------------------------------------------------

/// One choice Muse offers for an approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuseChoice {
    /// The id `approval/decide` names.
    pub choice_id: String,
    /// The label.
    pub label: String,
    /// `approved`, `approvedForSession`, `approvedPolicyAmendment`, `denied`, `abort`, ...
    pub decision: String,
    /// `once`, `session`, `localPersistent`, ...
    pub scope: String,
}

/// An `approval/requested` the user must answer.
#[derive(Debug, Clone, PartialEq)]
pub struct MuseApproval {
    /// The approval id Muse supplied (`approval/decide` uses this raw id verbatim).
    pub approval_id: String,
    /// `currentRequirementId`, echoed by `approval/decide`.
    pub requirement_id: Value,
    /// The offered choices.
    pub choices: Vec<MuseChoice>,
    /// The runtime request kind (`command`, `file-read`, `file-change`, `permission`).
    pub kind: &'static str,
    /// The prompt: the command, path, host, target or tool name.
    pub title: String,
    /// The raw notification params.
    pub detail: Value,
}

/// `museApprovalDecision`: the runtime decision a Muse choice stands for. `acceptAlways` has no
/// runtime counterpart, so a `localPersistent` amendment maps to nothing.
fn choice_decision(choice: &MuseChoice) -> Option<ApprovalDecision> {
    match choice.decision.as_str() {
        "approved" => Some(ApprovalDecision::Accept),
        "approvedForSession" => Some(ApprovalDecision::AcceptForSession),
        "approvedPolicyAmendment" if choice.scope == "session" => {
            Some(ApprovalDecision::AcceptForSession)
        }
        "denied" | "deniedPolicyAmendment" => Some(ApprovalDecision::Decline),
        "abort" => Some(ApprovalDecision::Cancel),
        _ => None,
    }
}

impl MuseApproval {
    /// Reads `approval/requested` / `approval/updated` params; `None` when they are malformed.
    #[must_use]
    pub fn from_params(params: &Value) -> Option<Self> {
        let approval_id = params.get("approvalId")?.as_str()?.to_owned();
        let requirement_id = params.get("currentRequirementId")?.clone();
        let choices = params
            .get("availableChoices")?
            .as_array()?
            .iter()
            .filter_map(|choice| {
                let text = |key: &str| choice.get(key).and_then(Value::as_str).map(str::to_owned);
                Some(MuseChoice {
                    choice_id: text("choiceId")?,
                    label: text("label").unwrap_or_default(),
                    decision: text("decision")?,
                    scope: text("scope").unwrap_or_default(),
                })
            })
            .collect();
        let subject = params.get("subject")?;
        let subject_text = |key: &str| subject.get(key).and_then(Value::as_str);
        let kind = match subject_text("kind") {
            Some("shell") => "command",
            Some("fileAccess") if subject_text("access") == Some("read") => "file-read",
            Some("fileAccess") => "file-change",
            _ => "permission",
        };
        let title = subject_text("command")
            .or_else(|| subject_text("path"))
            .or_else(|| subject_text("host"))
            .or_else(|| subject_text("target"))
            .or_else(|| params.get("toolName").and_then(Value::as_str))
            .unwrap_or("Muse requests permission")
            .to_owned();
        Some(Self {
            approval_id,
            requirement_id,
            choices,
            kind,
            title,
            detail: params.clone(),
        })
    }

    /// `museApprovalChoices`: the best-ranked choice per decision (`once` before `session`
    /// before persistent, plain before policy amendment); decline falls back to abort.
    #[must_use]
    pub fn choices_by_decision(&self) -> Vec<(ApprovalDecision, &MuseChoice)> {
        let rank = |choice: &MuseChoice| {
            let scope = match choice.scope.as_str() {
                "once" => 0,
                "session" => 2,
                _ => 4,
            };
            scope + u8::from(choice.decision.ends_with("PolicyAmendment"))
        };
        let mut best: Vec<(ApprovalDecision, &MuseChoice)> = Vec::new();
        for choice in &self.choices {
            let Some(decision) = choice_decision(choice) else {
                continue;
            };
            match best.iter_mut().find(|(known, _)| *known == decision) {
                Some(entry) if rank(entry.1) > rank(choice) => entry.1 = choice,
                Some(_) => {}
                None => best.push((decision, choice)),
            }
        }
        let abort = best
            .iter()
            .find(|(known, _)| *known == ApprovalDecision::Cancel)
            .map(|(_, choice)| *choice);
        if !best
            .iter()
            .any(|(known, _)| *known == ApprovalDecision::Decline)
            && let Some(abort) = abort
        {
            best.push((ApprovalDecision::Decline, abort));
        }
        best
    }

    /// The choice `approval/decide` sends for `decision`: an unoffered session approval narrows
    /// to a one-time approval, an unoffered cancel widens to decline.
    #[must_use]
    pub fn choice_for(&self, decision: ApprovalDecision) -> Option<&MuseChoice> {
        let choices = self.choices_by_decision();
        let find = |wanted| {
            choices
                .iter()
                .find(|(known, _)| *known == wanted)
                .map(|(_, choice)| *choice)
        };
        let fallback = match decision {
            ApprovalDecision::AcceptForSession => Some(ApprovalDecision::Accept),
            ApprovalDecision::Cancel => Some(ApprovalDecision::Decline),
            ApprovalDecision::Accept | ApprovalDecision::Decline => None,
        };
        find(decision).or_else(|| fallback.and_then(find))
    }
}

// ---------------------------------------------------------------------------------------------
// Projection
// ---------------------------------------------------------------------------------------------

/// Tools whose rows TS renders natively (todo list, questions, workflow); their tool items are
/// hidden unless they failed (`TOOLS_WITH_NATIVE_ROWS`).
const TOOLS_WITH_NATIVE_ROWS: [&str; 3] = ["write_todos", "request_user_input", "workflow"];

/// The item fields the projection reads, merged across revisions and deltas.
#[derive(Debug, Clone, Default)]
struct MuseItemState {
    kind: String,
    revision: i64,
    status: String,
    item: Map<String, Value>,
    /// How much of the display text is already streamed.
    emitted: String,
    tool_started: bool,
    settled: bool,
}

impl MuseItemState {
    fn text(&self, key: &str) -> Option<&str> {
        self.item.get(key).and_then(Value::as_str)
    }

    /// The assistant/reasoning text: `text ?? summary.join("\n") ?? fallbackText`.
    fn display_text(&self) -> String {
        if let Some(text) = self.text("text") {
            return text.to_owned();
        }
        if let Some(summary) = self.item.get("summary").and_then(Value::as_array) {
            return summary
                .iter()
                .map(|part| part.as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n");
        }
        self.text("fallbackText").unwrap_or_default().to_owned()
    }

    /// `museItemStatus` collapsed to success.
    fn succeeded(&self) -> bool {
        self.status == "completed"
            && !(self.kind == "compaction"
                && self
                    .text("outcome")
                    .is_some_and(|outcome| outcome != "compacted"))
    }

    fn tool_name(&self) -> String {
        self.text("tool").unwrap_or(&self.kind).to_owned()
    }

    fn parsed_args(&self) -> Option<Map<String, Value>> {
        let args = self.text("args")?;
        serde_json::from_str::<Value>(args)
            .ok()
            .and_then(|value| value.as_object().cloned())
    }

    /// The ACP tool kind (`museToolPresentation`'s `command_execution` / `file_change` /
    /// `web_search` / `dynamic_tool` split).
    fn tool_kind(&self) -> Option<&'static str> {
        let tool = self.text("tool").unwrap_or_default().to_ascii_lowercase();
        if self.kind == "userShell"
            || ["shell", "bash", "exec_command"]
                .iter()
                .any(|t| tool.contains(t))
        {
            return Some("execute");
        }
        if self.kind != "toolCall" {
            return None;
        }
        let name = self.tool_name().to_ascii_lowercase();
        if ["write", "edit", "patch"].iter().any(|t| name.contains(t)) {
            let has_path = self.parsed_args().is_some_and(|args| {
                ["file_path", "path", "filePath"].iter().any(|key| {
                    args.get(*key)
                        .and_then(Value::as_str)
                        .is_some_and(|path| !path.trim().is_empty())
                })
            });
            if has_path {
                return Some("edit");
            }
        }
        if ["web", "browse", "fetch"].iter().any(|t| name.contains(t)) {
            return Some("fetch");
        }
        None
    }

    fn tool_title(&self) -> String {
        match self.kind.as_str() {
            "subagent" => self
                .text("objective")
                .filter(|text| !text.is_empty())
                .or_else(|| self.text("role").filter(|text| !text.is_empty()))
                .unwrap_or("Muse agent")
                .to_owned(),
            "workflow" => self
                .text("entryId")
                .filter(|text| !text.is_empty())
                .unwrap_or("Workflow")
                .to_owned(),
            _ => self.tool_name(),
        }
    }

    fn tool_input(&self) -> Value {
        if self.kind == "userShell"
            && let Some(command) = self.text("commandText")
        {
            return json!({ "command": command });
        }
        match self.parsed_args() {
            Some(args) => Value::Object(args),
            None => self.item.get("args").cloned().unwrap_or(Value::Null),
        }
    }

    /// The tool output text (`museToolPresentation`), led by the failure detail.
    fn tool_output(&self) -> Value {
        let text = self
            .text("visibleOutput")
            .map(str::to_owned)
            .or_else(|| {
                self.item
                    .get("result")
                    .and_then(|result| result.get("summary"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| self.text("text").map(str::to_owned))
            .or_else(|| {
                self.item
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
            })
            .or_else(|| self.text("finalSummary").map(str::to_owned))
            .or_else(|| self.text("fallbackText").map(str::to_owned))
            .or_else(|| self.text("objective").map(str::to_owned))
            .unwrap_or_default();
        let failed = self.status != "inProgress" && self.status != "cancelled" && !self.succeeded();
        let text = if failed {
            let detail = self
                .text("failureReason")
                .filter(|reason| !reason.is_empty())
                .map_or_else(|| format!("Muse reported {}.", self.status), str::to_owned);
            [detail, text]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            text
        };
        let mut output = json!({ "text": text });
        if let Some(code) = self.item.get("exitCode") {
            output["exitCode"] = code.clone();
        }
        output
    }
}

/// How a Muse turn settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuseTurnOutcome {
    /// `terminal: completed`.
    Completed,
    /// `terminal: cancelled`.
    Interrupted,
    /// Any other terminal, or a delivery gap.
    Failed(String),
}

/// What one notification did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MuseApply {
    /// Runtime events, in order.
    pub events: Vec<ProviderRuntimeEvent>,
    /// A new approval the driver must put to the user.
    pub approval: Option<MuseApproval>,
    /// Every approval Muse settled itself (another client, a policy, the turn ending).
    pub resolved_approvals: Vec<(String, Option<ApprovalDecision>)>,
    /// The turn's outcome, once it settled.
    pub outcome: Option<MuseTurnOutcome>,
}

/// The stage of a native approval the projector still expects Muse to settle.
#[derive(Debug, Clone)]
struct MuseApprovalTrack {
    requirement_id: Value,
    answered: bool,
}

/// Turns one session's notifications for one turn into runtime events.
#[derive(Debug, Clone)]
pub struct MuseTurnProjector {
    session_id: String,
    turn_id: String,
    items: HashMap<String, MuseItemState>,
    /// Item order of first sight, so settling walks items deterministically.
    order: Vec<String>,
    approvals: HashMap<String, MuseApprovalTrack>,
    settled_approvals: BTreeSet<String>,
    partial_usage: Option<Map<String, Value>>,
    settled: bool,
}

impl MuseTurnProjector {
    /// A projector for `turn_id` of `session_id`.
    #[must_use]
    pub fn new(session_id: &str, turn_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            turn_id: turn_id.to_owned(),
            items: HashMap::new(),
            order: Vec::new(),
            approvals: HashMap::new(),
            settled_approvals: BTreeSet::new(),
            partial_usage: None,
            settled: false,
        }
    }

    /// The turn id.
    #[must_use]
    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    /// Whether `turn/completed` (or a gap) settled the turn.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.settled
    }

    fn approval_event(approval: &MuseApproval) -> ProviderRuntimeEvent {
        ProviderRuntimeEvent::ApprovalRequested {
            request_id: approval.approval_id.clone(),
            kind: approval.kind.to_owned(),
            title: approval.title.clone(),
            detail: approval.detail.clone(),
        }
    }

    /// Ends every approval Muse left open, in id order so the projected events are deterministic.
    fn drain_approvals(&mut self, apply: &mut MuseApply) {
        let mut approval_ids: Vec<String> = self.approvals.keys().cloned().collect();
        approval_ids.sort();
        for approval_id in approval_ids {
            self.approvals.remove(&approval_id);
            apply
                .resolved_approvals
                .push((approval_id, Some(ApprovalDecision::Cancel)));
        }
    }

    /// Applies one notification.
    pub fn apply(&mut self, method: &str, params: &Value) -> MuseApply {
        let mut apply = MuseApply::default();
        if self.settled || method == "usage/changed" {
            return apply;
        }
        if params.get("sessionId").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return apply;
        }
        if method == "view/gap" {
            self.settled = true;
            self.drain_approvals(&mut apply);
            apply.outcome = Some(MuseTurnOutcome::Failed(
                "Muse delivery gap requires session recovery".to_owned(),
            ));
            return apply;
        }
        // Workflow-child approvals carry the child's run id, not a session turn.
        let child_approval =
            params.get("subagentOrigin").is_some() && method.starts_with("approval/");
        if !child_approval
            && let Some(turn_id) = params.get("turnId").and_then(Value::as_str)
            && turn_id != self.turn_id
        {
            return apply;
        }
        match method {
            "item/started" | "item/updated" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.item_event(item, &mut apply.events);
                }
            }
            "item/delta" => self.item_delta(params, &mut apply.events),
            "turn/completed" => self.turn_completed(params, &mut apply),
            "session/tokenUsage" => self.token_usage(params, &mut apply.events),
            "session/todoListChanged" => {
                apply.events.push(ProviderRuntimeEvent::PlanUpdated {
                    entries: muse_todo_entries(params),
                });
            }
            "approval/requested" => {
                let Some(approval) = MuseApproval::from_params(params) else {
                    return apply;
                };
                if self.settled_approvals.contains(&approval.approval_id) {
                    return apply;
                }
                if !self.approvals.contains_key(&approval.approval_id) {
                    self.approvals.insert(
                        approval.approval_id.clone(),
                        MuseApprovalTrack {
                            requirement_id: approval.requirement_id.clone(),
                            answered: false,
                        },
                    );
                    apply.events.push(Self::approval_event(&approval));
                }
                apply.approval = Some(approval);
            }
            "approval/updated" => {
                let Some(approval) = MuseApproval::from_params(params) else {
                    return apply;
                };
                let Some(track) = self.approvals.get_mut(&approval.approval_id) else {
                    return apply;
                };
                let re_prompt = track.answered && track.requirement_id != approval.requirement_id;
                track.requirement_id = approval.requirement_id.clone();
                if re_prompt {
                    track.answered = false;
                    apply.events.push(Self::approval_event(&approval));
                }
                apply.approval = Some(approval);
            }
            "approval/resolved" => {
                if let Some(id) = params.get("approvalId").and_then(Value::as_str)
                    && self.approvals.remove(id).is_some()
                {
                    self.settled_approvals.insert(id.to_owned());
                    let decision =
                        params
                            .get("decision")
                            .and_then(Value::as_str)
                            .and_then(|decision| {
                                choice_decision(&MuseChoice {
                                    choice_id: String::new(),
                                    label: String::new(),
                                    decision: decision.to_owned(),
                                    scope: "once".to_owned(),
                                })
                            });
                    apply.resolved_approvals.push((id.to_owned(), decision));
                }
            }
            _ => {}
        }
        apply
    }

    /// Marks an approval the driver answered itself; Muse still owns its final resolution.
    pub fn approval_answered(&mut self, approval_id: &str) {
        if let Some(track) = self.approvals.get_mut(approval_id) {
            track.answered = true;
        }
    }

    fn item_event(&mut self, item: &Value, out: &mut Vec<ProviderRuntimeEvent>) {
        let Some(item) = item.as_object() else { return };
        let Some(item_id) = item.get("itemId").and_then(Value::as_str) else {
            return;
        };
        if item
            .get("turnId")
            .and_then(Value::as_str)
            .is_some_and(|turn| turn != self.turn_id)
        {
            return;
        }
        let revision = item.get("revision").and_then(Value::as_i64).unwrap_or(0);
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let state = match self.items.get_mut(item_id) {
            Some(state) if state.revision >= revision => return,
            Some(state) => state,
            None => {
                self.order.push(item_id.to_owned());
                self.items.entry(item_id.to_owned()).or_default()
            }
        };
        kind.clone_into(&mut state.kind);
        state.revision = revision;
        status.clone_into(&mut state.status);
        state.item.clone_from(item);
        let item_id = item_id.to_owned();
        Self::publish(&item_id, state, out);
    }

    fn item_delta(&mut self, params: &Value, out: &mut Vec<ProviderRuntimeEvent>) {
        let (Some(item_id), Some(delta)) = (
            params.get("itemId").and_then(Value::as_str),
            params.get("delta").and_then(Value::as_str),
        ) else {
            return;
        };
        let Some(state) = self.items.get_mut(item_id) else {
            return;
        };
        if state.status != "inProgress" {
            return;
        }
        let field = params
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or("text");
        let append = |item: &mut Map<String, Value>, key: &str| {
            let previous = item.get(key).and_then(Value::as_str).unwrap_or_default();
            let next = format!("{previous}{delta}");
            item.insert(key.to_owned(), Value::String(next));
        };
        if field == "text" {
            append(&mut state.item, "text");
        } else if field == "output" || field == "visibleOutput" {
            append(&mut state.item, "visibleOutput");
        } else if let Some(index) = field.strip_prefix("summary.") {
            let Ok(index) = index.parse::<usize>() else {
                return;
            };
            if index >= 100 {
                return;
            }
            let mut summary: Vec<Value> = state
                .item
                .get("summary")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            while summary.len() <= index {
                summary.push(Value::String(String::new()));
            }
            let previous = summary[index].as_str().unwrap_or_default();
            summary[index] = Value::String(format!("{previous}{delta}"));
            state
                .item
                .insert("summary".to_owned(), Value::Array(summary));
        } else {
            return;
        }
        let item_id = item_id.to_owned();
        Self::publish(&item_id, state, out);
    }

    /// `publishItem`: assistant and reasoning text stream as the suffix not yet sent; tool items
    /// start on first sight and complete once settled.
    fn publish(item_id: &str, state: &mut MuseItemState, out: &mut Vec<ProviderRuntimeEvent>) {
        if state.settled {
            return;
        }
        let settled = state.status != "inProgress";
        match state.kind.as_str() {
            "userMessage" | "reminderChild" | "compaction" => {}
            "agentMessage" | "reasoning" => {
                let text = state.display_text();
                if let Some(suffix) = text.strip_prefix(state.emitted.as_str())
                    && !suffix.is_empty()
                {
                    let delta = suffix.to_owned();
                    state.emitted = text;
                    out.push(if state.kind == "agentMessage" {
                        ProviderRuntimeEvent::AssistantDelta {
                            item_key: item_id.to_owned(),
                            text: delta,
                        }
                    } else {
                        ProviderRuntimeEvent::ReasoningDelta {
                            item_key: item_id.to_owned(),
                            text: delta,
                        }
                    });
                }
                if settled {
                    state.settled = true;
                    if state.kind == "agentMessage" {
                        out.push(ProviderRuntimeEvent::AssistantCompleted {
                            item_key: item_id.to_owned(),
                        });
                    }
                }
            }
            _ => {
                let native_row = state.kind == "toolCall"
                    && state
                        .text("tool")
                        .is_some_and(|tool| TOOLS_WITH_NATIVE_ROWS.contains(&tool))
                    && state.status != "failed";
                if native_row {
                    return;
                }
                if !state.tool_started {
                    state.tool_started = true;
                    out.push(ProviderRuntimeEvent::ToolCallStarted {
                        item_key: item_id.to_owned(),
                        title: state.tool_title(),
                        input: state.tool_input(),
                        kind: state.tool_kind().map(str::to_owned),
                    });
                }
                if settled {
                    state.settled = true;
                    out.push(ProviderRuntimeEvent::ToolCallCompleted {
                        item_key: item_id.to_owned(),
                        output: state.tool_output(),
                        success: state.succeeded(),
                    });
                }
            }
        }
    }

    fn token_usage(&mut self, params: &Value, out: &mut Vec<ProviderRuntimeEvent>) {
        let Some(usage) = params.get("usage") else {
            return;
        };
        let count = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
        let cached = usage
            .get("cacheReadTokens")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| count(usage, "cachedTokens"));
        let previous = self.partial_usage.clone().unwrap_or_default();
        let sum = |key: &str, add: u64| {
            json!(previous.get(key).and_then(Value::as_u64).unwrap_or(0) + add)
        };
        let mut next = Map::new();
        next.insert(
            "inputTokens".into(),
            sum("inputTokens", count(params, "promptTokens")),
        );
        next.insert(
            "outputTokens".into(),
            sum("outputTokens", count(usage, "outputTokens")),
        );
        next.insert("cachedInputTokens".into(), sum("cachedInputTokens", cached));
        next.insert(
            "reasoningTokens".into(),
            sum("reasoningTokens", count(usage, "reasoningTokens")),
        );
        if usage.get("cacheWriteTokens").is_some() || previous.contains_key("cacheCreationTokens") {
            next.insert(
                "cacheCreationTokens".into(),
                sum("cacheCreationTokens", count(usage, "cacheWriteTokens")),
            );
        }
        self.partial_usage = Some(next.clone());
        out.push(ProviderRuntimeEvent::TokenUsage {
            usage: Value::Object(next),
        });
    }

    fn turn_completed(&mut self, params: &Value, apply: &mut MuseApply) {
        if params.get("turnId").and_then(Value::as_str) != Some(self.turn_id.as_str()) {
            return;
        }
        self.settled = true;
        if let Some(usage) = params.get("usage") {
            let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            let input = self
                .partial_usage
                .as_ref()
                .and_then(|partial| partial.get("inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or_else(|| count("inputTokens"));
            let mut total = json!({
                "inputTokens": input,
                "outputTokens": count("outputTokens"),
                "cachedInputTokens": usage
                    .get("cacheReadTokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| count("cachedTokens")),
                "reasoningTokens": count("reasoningTokens"),
            });
            if let Some(write) = usage.get("cacheWriteTokens") {
                total["cacheCreationTokens"] = write.clone();
            }
            apply
                .events
                .push(ProviderRuntimeEvent::TokenUsage { usage: total });
        }
        // Items the turn left open close with it.
        for item_id in &self.order {
            if let Some(state) = self.items.get_mut(item_id)
                && !state.settled
            {
                if state.status == "inProgress" {
                    "cancelled".clone_into(&mut state.status);
                }
                Self::publish(item_id, state, &mut apply.events);
            }
        }
        self.drain_approvals(apply);
        let terminal = params
            .get("terminal")
            .and_then(Value::as_str)
            .unwrap_or_default();
        apply.outcome = Some(match terminal {
            "completed" => MuseTurnOutcome::Completed,
            "cancelled" => MuseTurnOutcome::Interrupted,
            _ => MuseTurnOutcome::Failed(
                params
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| params.get("reason").and_then(Value::as_str))
                    .filter(|message| !message.is_empty())
                    .map_or_else(|| format!("Muse turn ended {terminal}."), str::to_owned),
            ),
        });
    }
}

/// `session/todoListChanged` items as plan entries.
fn muse_todo_entries(params: &Value) -> Value {
    let entries: Vec<Value> = params
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            let text = item.get("text").and_then(Value::as_str)?.trim();
            let status = item.get("status").and_then(Value::as_str)?;
            if text.is_empty() || status == "cancelled" {
                return None;
            }
            let status = match status {
                "completed" => "completed",
                "inProgress" => "in_progress",
                _ => "pending",
            };
            Some(json!({"content": text, "status": status}))
        })
        .collect();
    Value::Array(entries)
}

// ---------------------------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------------------------

/// How to launch `muse serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuseDriverConfig {
    /// The Muse executable (`binaryPath`).
    pub program: String,
    /// Arguments before `serve` (`launchArgs`).
    pub launch_args: Vec<String>,
    /// Extra environment variables for the host.
    pub env: Vec<(String, String)>,
    /// The stdout frame limit.
    pub max_frame_bytes: usize,
}

impl Default for MuseDriverConfig {
    fn default() -> Self {
        Self {
            program: "muse".to_owned(),
            launch_args: Vec::new(),
            env: Vec::new(),
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct MuseDriver {
    config: MuseDriverConfig,
    approvals: ApprovalBroker,
}

/// `museServeArgs` for a writable session.
#[must_use]
pub fn muse_serve_args(full_access: bool) -> Vec<String> {
    let mut args = vec!["serve".to_owned(), "--trust-workspace".to_owned()];
    if full_access {
        args.push("--disable-sandbox".to_owned());
    }
    args
}

/// `museInitializeParams` for a writable session.
#[must_use]
pub fn muse_initialize_params() -> Value {
    json!({
        "clientInfo": {"name": "t3_code", "title": "T3 Code", "version": "1"},
        "capabilities": {"requestedCapabilities": ["sessionMcp"], "userInputDialogs": false},
    })
}

/// What the driver is waiting on before the turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Initialize,
    OpenSession,
    SetApprovalMode,
    SetModel,
    StartTurn,
    Other,
}

/// An in-flight client request.
#[derive(Debug)]
struct Pending {
    method: String,
    step: Step,
    deadline: Instant,
    frame: Value,
    attempt: u32,
}

/// The JSON-RPC side of one host connection.
struct Rpc {
    next_id: i64,
    pending: HashMap<i64, Pending>,
    session_id: Option<String>,
}

impl Rpc {
    fn new() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            session_id: None,
        }
    }

    /// Sends request `method`; a command adds a `commandId` (`command_id` when given).
    async fn request(
        &mut self,
        process: &mut BoundedNdjsonProcess,
        method: &str,
        step: Step,
        mut params: Map<String, Value>,
        command_id: Option<String>,
    ) -> Result<(), ProviderError> {
        if let Some(session_id) = &self.session_id {
            params
                .entry("sessionId")
                .or_insert_with(|| json!(session_id));
        }
        if method != "initialize" {
            params.insert(
                "commandId".to_owned(),
                json!(command_id.unwrap_or_else(mint_uuid_v7)),
            );
        }
        let id = self.next_id;
        self.next_id += 1;
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        process.send(&frame).await?;
        let timeout = if step == Step::Initialize {
            STARTUP_TIMEOUT
        } else {
            REQUEST_TIMEOUT
        };
        self.pending.insert(
            id,
            Pending {
                method: method.to_owned(),
                step,
                deadline: Instant::now() + timeout,
                frame,
                attempt: 1,
            },
        );
        Ok(())
    }

    /// Re-sends a retryable command under a new request id and the same `commandId`.
    async fn retry(
        &mut self,
        process: &mut BoundedNdjsonProcess,
        mut pending: Pending,
    ) -> Result<(), ProviderError> {
        let id = self.next_id;
        self.next_id += 1;
        pending.frame["id"] = json!(id);
        pending.attempt += 1;
        pending.deadline = Instant::now() + REQUEST_TIMEOUT;
        process.send(&pending.frame).await?;
        self.pending.insert(id, pending);
        Ok(())
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|pending| pending.deadline).min()
    }
}

/// A user decision the approval waiter delivers to the loop. The event loop owns the mutable
/// approval itself, so a waiter never holds a stale requirement or choice list.
struct DecisionReply {
    approval_id: String,
    broker_key: String,
    decision: ApprovalDecision,
}

/// Approval waiters registered with the shared broker. Dropping the guard aborts every detached
/// waiter before forgetting its broker key, including when `run_turn` itself is dropped mid-turn.
struct ApprovalWaiters {
    broker: ApprovalBroker,
    thread_id: String,
    waiters: Vec<(String, tokio::task::JoinHandle<()>)>,
}

impl ApprovalWaiters {
    fn new(broker: ApprovalBroker, thread_id: &str) -> Self {
        Self {
            broker,
            thread_id: thread_id.to_owned(),
            waiters: Vec::new(),
        }
    }

    fn contains(&self, broker_key: &str) -> bool {
        self.waiters.iter().any(|(id, _)| id == broker_key)
    }

    fn insert(&mut self, broker_key: String, handle: tokio::task::JoinHandle<()>) {
        self.waiters.push((broker_key, handle));
    }

    fn remove(&mut self, broker_key: &str) -> Option<tokio::task::JoinHandle<()>> {
        let at = self.waiters.iter().position(|(id, _)| id == broker_key)?;
        Some(self.waiters.remove(at).1)
    }
}

impl Drop for ApprovalWaiters {
    fn drop(&mut self) {
        for (broker_key, handle) in self.waiters.drain(..) {
            handle.abort();
            self.broker.forget(&self.thread_id, &broker_key);
        }
    }
}

/// Why the driver stopped before the turn settled normally.
enum Stop {
    Failed(String),
    Interrupted,
}

/// A broken child stdin loses the host connection; report the interruption when one is already
/// in progress, otherwise close the turn through the normal stderr-tail failure path.
fn transport_stop(interrupted: bool) -> Stop {
    if interrupted {
        Stop::Interrupted
    } else {
        Stop::Failed(String::new())
    }
}

fn muse_terminal_event(outcome: MuseTurnOutcome, interrupted: bool) -> ProviderRuntimeEvent {
    match outcome {
        MuseTurnOutcome::Completed => ProviderRuntimeEvent::TurnCompleted {
            stop_reason: "completed".to_owned(),
        },
        MuseTurnOutcome::Interrupted => ProviderRuntimeEvent::TurnInterrupted,
        MuseTurnOutcome::Failed(_) if interrupted => ProviderRuntimeEvent::TurnInterrupted,
        MuseTurnOutcome::Failed(message) => ProviderRuntimeEvent::TurnFailed { message },
    }
}

impl MuseDriver {
    /// A driver that launches per `config` and routes approvals through `approvals`.
    #[must_use]
    pub fn new(config: MuseDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &MuseDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers approvals with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }

    fn full_access(request: &ProviderTurnRequest) -> bool {
        request
            .projection
            .get("thread")
            .and_then(|thread| thread.get("runtimeMode"))
            .and_then(Value::as_str)
            == Some("full-access")
    }

    fn plan_mode(request: &ProviderTurnRequest) -> bool {
        request
            .projection
            .get("thread")
            .and_then(|thread| thread.get("interactionMode"))
            .and_then(Value::as_str)
            == Some("plan")
    }

    /// The workspace root: the canonical cwd (`museCanonicalPath`), the server's cwd without one.
    fn workspace_root(request: &ProviderTurnRequest) -> String {
        let cwd = request
            .cwd
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        std::fs::canonicalize(&cwd)
            .unwrap_or(cwd)
            .to_string_lossy()
            .into_owned()
    }

    // reason: one MSP event loop; the response, notification, request and timer arms share its
    // state and read best together.
    #[allow(clippy::too_many_lines)]
    async fn drive(
        &self,
        process: &mut BoundedNdjsonProcess,
        lines: &mut mpsc::UnboundedReceiver<BoundedLine>,
        request: &ProviderTurnRequest,
        events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
        mut interrupt: watch::Receiver<bool>,
        waiters: &mut ApprovalWaiters,
    ) -> Result<(), ProviderError> {
        let full_access = Self::full_access(request);
        let approval_mode = if full_access {
            "allowAll"
        } else {
            "promptUnmatched"
        };
        let permission_profile = if full_access {
            ":unrestricted"
        } else {
            ":ask-me"
        };
        let workspace_root = Self::workspace_root(request);
        let mut rpc = Rpc::new();
        let mut projector: Option<MuseTurnProjector> = None;
        let mut turn_requested = false;
        let mut interrupted = false;
        let mut interrupt_closed = false;
        let mut interrupt_deadline: Option<Instant> = None;
        let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<DecisionReply>();
        let mut active_approvals: HashMap<String, MuseApproval> = HashMap::new();
        let mut answered_approvals: HashMap<String, ApprovalDecision> = HashMap::new();
        let mut turn_started = false;
        let mut buffered_events = Vec::new();
        let mut buffered_outcome: Option<MuseTurnOutcome> = None;
        let broker_key = |approval_id: &str| {
            format!(
                "muse:{}:{}:{}",
                request.thread_id, request.run_id, approval_id
            )
        };

        if rpc
            .request(
                process,
                "initialize",
                Step::Initialize,
                as_map(muse_initialize_params()),
                None,
            )
            .await
            .is_err()
        {
            return closed(process, events, interrupted).await;
        }

        let stop = loop {
            let deadline = [rpc.next_deadline(), interrupt_deadline]
                .into_iter()
                .flatten()
                .min();
            let timer = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                line = lines.recv() => {
                    let value = match line {
                        None => break Stop::Failed(String::new()),
                        Some(BoundedLine::Oversized(length)) => break Stop::Failed(format!(
                            "Muse sent a {length}-byte frame over the {}-byte limit",
                            self.config.max_frame_bytes
                        )),
                        Some(BoundedLine::Text(_)) => continue,
                        Some(BoundedLine::Json(value)) => value,
                    };
                    match parse_muse_frame(&value) {
                        MuseFrame::Response { id, result } => {
                            let Some(pending) = id.as_i64().and_then(|id| rpc.pending.remove(&id)) else {
                                continue;
                            };
                            let value = match result {
                                Ok(value) => value,
                                Err(error) if pending.step == Step::StartTurn
                                    && error.retryable_nothing_admitted()
                                    && pending.attempt < TURN_START_ATTEMPTS =>
                                {
                                    let backoff = Duration::from_millis(50 << pending.attempt.min(5));
                                    tokio::time::sleep(backoff).await;
                                    if rpc.retry(process, pending).await.is_err() {
                                        break transport_stop(interrupted);
                                    }
                                    continue;
                                }
                                Err(error) => {
                                    if interrupted {
                                        break Stop::Interrupted;
                                    }
                                    break Stop::Failed(format!("Muse {} failed: {}", pending.method, error.message));
                                }
                            };
                            match pending.step {
                                Step::Initialize => {
                                    if value.pointer("/schema/fingerprint").and_then(Value::as_str).is_none() {
                                        break Stop::Failed("initialize result has no schema fingerprint".to_owned());
                                    }
                                    if value.pointer("/schema/version").and_then(Value::as_i64) != Some(1) {
                                        break Stop::Failed("Muse SDK returned an unsupported protocol envelope version.".to_owned());
                                    }
                                    if process.send(&json!({"jsonrpc": "2.0", "method": "initialized"})).await.is_err() {
                                        break transport_stop(interrupted);
                                    }
                                    let session_id = request.resume.clone().unwrap_or_else(mint_uuid_v7);
                                    rpc.session_id = Some(session_id);
                                    let params = if request.resume.is_some() {
                                        json!({"excludeItems": true, "permissionProfile": permission_profile})
                                    } else {
                                        let mut params = json!({
                                            "workspaceRoot": workspace_root,
                                            "providerId": "meta",
                                            "approvalMode": approval_mode,
                                            "permissionProfile": permission_profile,
                                        });
                                        if let Some(model) = &request.model {
                                            params["modelId"] = json!(model);
                                        }
                                        params
                                    };
                                    let method = if request.resume.is_some() { "session/resume" } else { "session/start" };
                                    if rpc.request(process, method, Step::OpenSession, as_map(params), None).await.is_err() {
                                        break transport_stop(interrupted);
                                    }
                                }
                                Step::OpenSession => {
                                    let session_id = rpc.session_id.clone().unwrap_or_default();
                                    if value.pointer("/session/sessionId").and_then(Value::as_str) != Some(session_id.as_str()) {
                                        break Stop::Failed("Muse returned a different session identity".to_owned());
                                    }
                                    if value.pointer("/history/noneReason").and_then(Value::as_str) == Some("projectionUnavailable") {
                                        break Stop::Failed("Muse cannot stream this session because its live view is unavailable".to_owned());
                                    }
                                    emit(events, ProviderRuntimeEvent::SessionReady { native_thread_id: session_id })?;
                                    if request.resume.is_some() {
                                        if rpc.request(process, "session/setApprovalMode", Step::SetApprovalMode, as_map(json!({"mode": approval_mode})), None).await.is_err() {
                                            break transport_stop(interrupted);
                                        }
                                        let current = value.pointer("/session/modelId").and_then(Value::as_str);
                                        if let Some(model) = request.model.as_deref().filter(|model| Some(*model) != current)
                                            && rpc.request(process, "session/setModel", Step::SetModel, as_map(json!({"model": {"modelId": model, "providerId": "meta"}})), None).await.is_err()
                                        {
                                            break transport_stop(interrupted);
                                        }
                                    }
                                }
                                Step::SetApprovalMode | Step::SetModel | Step::StartTurn | Step::Other => {}
                            }
                            if pending.step == Step::StartTurn {
                                let turn_id = projector.as_ref().map(|projector| projector.turn_id().to_owned()).unwrap_or_default();
                                if value.get("turnId").and_then(Value::as_str) != Some(turn_id.as_str()) {
                                    break Stop::Failed("Muse admitted an unowned turn".to_owned());
                                }
                                emit(events, ProviderRuntimeEvent::TurnStarted { native_turn_id: turn_id })?;
                                turn_started = true;
                                for event in buffered_events.drain(..) {
                                    emit(events, event)?;
                                }
                                if let Some(outcome) = buffered_outcome.take() {
                                    return emit(events, muse_terminal_event(outcome, interrupted));
                                }
                            }
                            // The turn starts once the session is open and configured.
                            let configuring = rpc.pending.values().any(|pending| matches!(pending.step, Step::Initialize | Step::OpenSession | Step::SetApprovalMode | Step::SetModel));
                            if !turn_requested && rpc.session_id.is_some() && !configuring {
                                if interrupted {
                                    break Stop::Interrupted;
                                }
                                turn_requested = true;
                                let turn_id = mint_uuid_v7();
                                let session_id = rpc.session_id.clone().unwrap_or_default();
                                projector = Some(MuseTurnProjector::new(&session_id, &turn_id));
                                let display = if request.input_text.is_empty() { "Image attachment" } else { request.input_text.as_str() };
                                let params = json!({
                                    "input": [{"type": "text", "text": request.input_text}],
                                    "displayText": display,
                                    // Resumed sessions retain old roots; pin edits to the current checkout.
                                    "workspaceRoots": [workspace_root],
                                    "ifBusy": "queue",
                                });
                                if rpc.request(process, "turn/start", Step::StartTurn, as_map(params), Some(turn_id)).await.is_err() {
                                    break transport_stop(interrupted);
                                }
                            }
                        }
                        MuseFrame::ServerRequest { id, method, .. } => {
                            let user_input = method == "userInput/request";
                            let reply = if method == "approval/request" {
                                json!({"jsonrpc": "2.0", "id": id, "result": {}})
                            } else {
                                json!({"jsonrpc": "2.0", "id": id, "error": {
                                    "code": -32601,
                                    "message": format!("Unsupported Muse server request: {method}"),
                                }})
                            };
                            if process.send(&reply).await.is_err() {
                                break transport_stop(interrupted);
                            }
                            if user_input {
                                break Stop::Failed("Muse requested user input, which this client does not support".to_owned());
                            }
                        }
                        MuseFrame::Notification { method, params } => {
                            if method == "userInput/requested" {
                                break Stop::Failed("Muse requested user input, which this client does not support".to_owned());
                            }
                            let Some(turn) = projector.as_mut() else { continue };
                            let apply = turn.apply(&method, &params);
                            if let Some(approval) = apply.approval {
                                let approval_id = approval.approval_id.clone();
                                let key = broker_key(&approval_id);
                                let prompted = apply.events.iter().any(|event| matches!(
                                    event,
                                    ProviderRuntimeEvent::ApprovalRequested { request_id, .. }
                                        if *request_id == approval_id
                                ));
                                active_approvals.insert(approval_id.clone(), approval);
                                if prompted && !waiters.contains(&key) {
                                    // Register before the request reaches the client: an immediate answer can
                                    // never race the broker entry into existence.
                                    let receiver = self.approvals.register(&request.thread_id, &key);
                                    let reply_tx = reply_tx.clone();
                                    let task_id = approval_id.clone();
                                    let task_key = key.clone();
                                    let handle = tokio::spawn(async move {
                                        if let Ok(decision) = receiver.await {
                                            let _ = reply_tx.send(DecisionReply {
                                                approval_id: task_id,
                                                broker_key: task_key,
                                                decision,
                                            });
                                        }
                                    });
                                    waiters.insert(key, handle);
                                }
                            }
                            for event in &apply.events {
                                if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } = event {
                                    answered_approvals.remove(request_id);
                                }
                            }
                            for event in apply.events {
                                let event = match event {
                                    ProviderRuntimeEvent::ApprovalRequested {
                                        request_id,
                                        kind,
                                        title,
                                        detail,
                                    } => ProviderRuntimeEvent::ApprovalRequested {
                                        request_id: broker_key(&request_id),
                                        kind,
                                        title,
                                        detail,
                                    },
                                    event => event,
                                };
                                if turn_started {
                                    emit(events, event)?;
                                } else {
                                    buffered_events.push(event);
                                }
                            }
                            for (approval_id, decision) in apply.resolved_approvals {
                                active_approvals.remove(&approval_id);
                                let answered_by_client = answered_approvals.remove(&approval_id).is_some();
                                let key = broker_key(&approval_id);
                                if let Some(handle) = waiters.remove(&key) {
                                    handle.abort();
                                }
                                self.approvals.forget(&request.thread_id, &key);
                                if !answered_by_client {
                                    let event = ProviderRuntimeEvent::ApprovalResolved {
                                        request_id: key,
                                        decision: decision.unwrap_or(ApprovalDecision::Cancel),
                                    };
                                    if turn_started {
                                        emit(events, event)?;
                                    } else {
                                        buffered_events.push(event);
                                    }
                                }
                            }
                            if let Some(outcome) = apply.outcome {
                                if turn_started {
                                    return emit(events, muse_terminal_event(outcome, interrupted));
                                }
                                buffered_outcome = Some(outcome);
                            }
                        }
                        MuseFrame::Invalid(_) => {}
                    }
                }
                reply = reply_rx.recv() => {
                    let Some(DecisionReply { approval_id, broker_key, decision }) = reply else { continue };
                    drop(waiters.remove(&broker_key));
                    let Some(approval) = active_approvals.get(&approval_id).cloned() else { continue };
                    if let Some(turn) = projector.as_mut() {
                        turn.approval_answered(&approval_id);
                    }
                    answered_approvals.insert(approval_id.clone(), decision);
                    if let Some(choice) = approval.choice_for(decision) {
                        let params = json!({
                            "approvalId": approval.approval_id,
                            "requirementId": approval.requirement_id,
                            "choiceId": choice.choice_id,
                        });
                        if rpc.request(process, "approval/decide", Step::Other, as_map(params), None).await.is_err() {
                            break transport_stop(interrupted);
                        }
                    }
                    let event = ProviderRuntimeEvent::ApprovalResolved {
                        request_id: broker_key,
                        decision,
                    };
                    if turn_started {
                        emit(events, event)?;
                    } else {
                        buffered_events.push(event);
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
                    let Some(turn_id) = projector.as_ref().map(|turn| turn.turn_id().to_owned()) else {
                        // No turn was asked for yet: nothing runs.
                        break Stop::Interrupted;
                    };
                    if rpc.request(process, "turn/interrupt", Step::Other, as_map(json!({"turnId": turn_id})), None).await.is_err() {
                        break transport_stop(interrupted);
                    }
                    interrupt_deadline = Some(Instant::now() + REQUEST_TIMEOUT);
                }
                () = timer => {
                    let now = Instant::now();
                    if interrupt_deadline.is_some_and(|deadline| deadline <= now) {
                        break Stop::Interrupted;
                    }
                    let expired = rpc.pending.iter().find(|(_, pending)| pending.deadline <= now).map(|(id, _)| *id);
                    if let Some(id) = expired
                        && let Some(pending) = rpc.pending.remove(&id)
                    {
                        if interrupted {
                            break Stop::Interrupted;
                        }
                        break Stop::Failed(format!("Muse {} timed out; its host was closed", pending.method));
                    }
                }
            }
        };
        match stop {
            Stop::Interrupted => emit(events, ProviderRuntimeEvent::TurnInterrupted),
            Stop::Failed(message) if message.is_empty() => {
                closed(process, events, interrupted).await
            }
            Stop::Failed(message) => emit(events, ProviderRuntimeEvent::TurnFailed { message }),
        }
    }
}

/// The connection closed before the turn settled.
async fn closed(
    process: &mut BoundedNdjsonProcess,
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    interrupted: bool,
) -> Result<(), ProviderError> {
    if interrupted {
        return emit(events, ProviderRuntimeEvent::TurnInterrupted);
    }
    process.stderr_finished_within(STDERR_FLUSH_WAIT).await;
    let mut message = "Muse connection closed unexpectedly".to_owned();
    let tail = process.stderr_tail();
    if !tail.is_empty() {
        message.push('\n');
        message.push_str(&tail);
    }
    emit(events, ProviderRuntimeEvent::TurnFailed { message })
}

fn as_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

impl ProviderDriver for MuseDriver {
    fn kind(&self) -> &'static str {
        "muse"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        if Self::plan_mode(&request) {
            return emit(
                &events,
                ProviderRuntimeEvent::TurnFailed {
                    message: "Muse does not support dedicated Plan mode".to_owned(),
                },
            );
        }
        let mut args = self.config.launch_args.clone();
        args.extend(muse_serve_args(Self::full_access(&request)));
        let mut env: Vec<(String, String)> = self
            .config
            .env
            .iter()
            .filter(|(key, _)| !key.eq_ignore_ascii_case("META_API_KEY"))
            .cloned()
            .collect();
        env.push(("MUSE_NO_AUTO_UPDATE".to_owned(), "1".to_owned()));
        let (mut process, mut lines) = BoundedNdjsonProcess::spawn(&BoundedSpawn {
            program: &self.config.program,
            args: &args,
            cwd: request.cwd.as_deref().map(Path::new),
            env: &env,
            // Muse must use its own sign-in, never an inherited API key (`makeMuseEnvironment`).
            env_remove: &["META_API_KEY"],
            max_frame_bytes: self.config.max_frame_bytes,
        })?;
        let mut waiters = ApprovalWaiters::new(self.approvals.clone(), &request.thread_id);
        let outcome = self
            .drive(
                &mut process,
                &mut lines,
                &request,
                &events,
                interrupt,
                &mut waiters,
            )
            .await;
        drop(waiters);
        process.shutdown(SHUTDOWN_GRACE).await;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_into_responses_notifications_and_server_requests() {
        assert!(matches!(
            parse_muse_frame(&json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}})),
            MuseFrame::Response { result: Ok(_), .. }
        ));
        let MuseFrame::Response {
            result: Err(error), ..
        } = parse_muse_frame(&json!({
            "jsonrpc":"2.0","id":3,"error":{"code":-32001,"message":"busy","data":{"kind":"overloaded"}}
        }))
        else {
            panic!("expected an error response");
        };
        assert!(error.retryable_nothing_admitted());
        assert!(matches!(
            parse_muse_frame(&json!({"jsonrpc":"2.0","method":"item/delta","params":{}})),
            MuseFrame::Notification { .. }
        ));
        assert!(matches!(
            parse_muse_frame(&json!({"jsonrpc":"2.0","id":1,"method":"approval/request"})),
            MuseFrame::ServerRequest { .. }
        ));
        assert!(matches!(
            parse_muse_frame(&json!({"id":1})),
            MuseFrame::Invalid(_)
        ));
    }

    #[test]
    fn minted_ids_are_uuid_v7() {
        let id = mint_uuid_v7();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "7");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(id, mint_uuid_v7());
    }

    #[test]
    fn approval_choices_rank_like_muse_approval_choices() {
        let approval = MuseApproval::from_params(&json!({
            "approvalId": "a1",
            "currentRequirementId": {"approvalId": "a1", "sourceIndex": 0},
            "subject": {"kind": "shell", "command": "ls"},
            "availableChoices": [
                {"choiceId": "allow_session_rule", "label": "Always", "decision": "approvedPolicyAmendment", "scope": "session"},
                {"choiceId": "allow_session", "label": "Session", "decision": "approvedForSession", "scope": "session"},
                {"choiceId": "allow_once", "label": "Once", "decision": "approved", "scope": "once"},
                {"choiceId": "abort", "label": "Reject", "decision": "abort", "scope": "once"},
            ],
        }))
        .unwrap();
        assert_eq!(approval.kind, "command");
        assert_eq!(approval.title, "ls");
        let choice = |decision| {
            approval
                .choice_for(decision)
                .map(|choice| choice.choice_id.as_str())
        };
        assert_eq!(choice(ApprovalDecision::Accept), Some("allow_once"));
        assert_eq!(
            choice(ApprovalDecision::AcceptForSession),
            Some("allow_session")
        );
        // Shell approvals offer abort instead of denied.
        assert_eq!(choice(ApprovalDecision::Decline), Some("abort"));
        assert_eq!(choice(ApprovalDecision::Cancel), Some("abort"));
    }

    #[test]
    fn serve_args_follow_muse_serve_args() {
        assert_eq!(muse_serve_args(false), vec!["serve", "--trust-workspace"]);
        assert_eq!(
            muse_serve_args(true),
            vec!["serve", "--trust-workspace", "--disable-sandbox"]
        );
    }
}
