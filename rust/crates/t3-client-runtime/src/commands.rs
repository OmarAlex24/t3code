//! Builders for the orchestration commands a client dispatches, as the wire JSON the contract
//! decodes (`OrchestrationV2Command`), plus fresh client-side ids.

use serde_json::{Map, Value, json};

use crate::error::ClientError;

/// How much a thread's agent may do without asking (`OrchestrationV2RuntimeMode`), the three the
/// web composer offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeMode {
    /// Every command and edit asks first.
    ApprovalRequired,
    /// Edits go through; commands ask.
    AutoAcceptEdits,
    /// Nothing asks.
    FullAccess,
}

impl RuntimeMode {
    /// Every mode, most guarded first.
    pub const ALL: [Self; 3] = [
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::FullAccess,
    ];

    /// The wire literal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::FullAccess => "full-access",
        }
    }

    /// The label a picker shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Approval required",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::FullAccess => "Full access",
        }
    }

    /// Parses a wire literal; `auto` (which this client does not offer) reads as auto-accept.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "approval-required" => Some(Self::ApprovalRequired),
            "auto-accept-edits" | "auto" => Some(Self::AutoAcceptEdits),
            "full-access" => Some(Self::FullAccess),
            _ => None,
        }
    }
}

/// An answer to an approval request (`ProviderApprovalDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalDecision {
    /// Approve this once.
    Accept,
    /// Approve this and its kind for the rest of the session.
    AcceptForSession,
    /// Approve this kind from now on.
    AcceptAlways,
    /// Refuse; the agent carries on without it.
    Decline,
    /// Refuse and stop the turn.
    Cancel,
}

impl ApprovalDecision {
    /// The wire literal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::AcceptForSession => "acceptForSession",
            Self::AcceptAlways => "acceptAlways",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }

    /// Parses a wire literal.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Accept,
            Self::AcceptForSession,
            Self::AcceptAlways,
            Self::Decline,
            Self::Cancel,
        ]
        .into_iter()
        .find(|decision| decision.as_str() == text)
    }
}

/// What a `runtime-request.respond` carries.
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeResponse {
    /// An approval decision.
    Decision(ApprovalDecision),
    /// Answers to a user-input request, by question id.
    Answers(Map<String, Value>),
}

/// The provider instance and model a thread runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSelection {
    /// The provider instance id (`server.getConfig` `providers[].instanceId`).
    pub instance_id: String,
    /// The model id.
    pub model: String,
}

impl ModelSelection {
    /// The wire object.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "instanceId": self.instance_id, "model": self.model })
    }
}

/// A random RFC 4122 version 4 UUID.
pub fn uuid_v4() -> Result<String, ClientError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| ClientError::Process(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// A fresh id with a readable prefix, e.g. `thread-<uuid>`.
pub fn new_id(prefix: &str) -> Result<String, ClientError> {
    Ok(format!("{prefix}-{}", uuid_v4()?))
}

/// `thread.create` in `runtime_mode`, the default interaction mode, with no worktree.
#[must_use]
pub fn thread_create(
    command_id: &str,
    thread_id: &str,
    project_id: &str,
    title: &str,
    model: &ModelSelection,
    runtime_mode: RuntimeMode,
) -> Value {
    json!({
        "type": "thread.create",
        "createdBy": "user",
        "creationSource": "web",
        "commandId": command_id,
        "threadId": thread_id,
        "projectId": project_id,
        "title": title,
        "modelSelection": model.to_value(),
        "runtimeMode": runtime_mode.as_str(),
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

/// `message.dispatch` of a user prompt that starts a run right away; `model` switches the
/// thread's model for this run on.
#[must_use]
pub fn message_dispatch(
    command_id: &str,
    thread_id: &str,
    message_id: &str,
    text: &str,
    model: Option<&ModelSelection>,
) -> Value {
    let mut command = json!({
        "type": "message.dispatch",
        "createdBy": "user",
        "creationSource": "web",
        "commandId": command_id,
        "threadId": thread_id,
        "messageId": message_id,
        "text": text,
        "attachments": [],
        "dispatchMode": { "type": "start_immediately" },
    });
    // An empty selection would be refused; the thread's own model applies instead.
    if let Some(model) =
        model.filter(|model| !model.instance_id.is_empty() && !model.model.is_empty())
    {
        command["modelSelection"] = model.to_value();
    }
    command
}

/// `thread.runtime-mode.set`.
#[must_use]
pub fn thread_runtime_mode_set(command_id: &str, thread_id: &str, mode: RuntimeMode) -> Value {
    json!({
        "type": "thread.runtime-mode.set",
        "commandId": command_id,
        "threadId": thread_id,
        "runtimeMode": mode.as_str(),
    })
}

/// `runtime-request.respond`: answers an approval or a user-input request.
#[must_use]
pub fn runtime_request_respond(
    command_id: &str,
    thread_id: &str,
    request_id: &str,
    response: &RuntimeResponse,
) -> Value {
    let mut command = json!({
        "type": "runtime-request.respond",
        "commandId": command_id,
        "threadId": thread_id,
        "requestId": request_id,
    });
    match response {
        RuntimeResponse::Decision(decision) => command["decision"] = json!(decision.as_str()),
        RuntimeResponse::Answers(answers) => command["answers"] = Value::Object(answers.clone()),
    }
    command
}

/// The host clock as an ISO instant, the way the contract's timestamps read.
pub fn now_iso() -> Result<String, ClientError> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| ClientError::Process(error.to_string()))?
        .as_millis();
    let millis = i64::try_from(millis).map_err(|error| ClientError::Process(error.to_string()))?;
    t3_contracts::DateTimeUtc::from_epoch_millis(millis)
        .map(t3_contracts::DateTimeUtc::to_iso_string)
        .map_err(|error| ClientError::Process(error.to_string()))
}

/// `thread.visit`: the user opened the thread at `visited_at` (an ISO instant).
#[must_use]
pub fn thread_visit(command_id: &str, thread_id: &str, visited_at: &str) -> Value {
    json!({
        "type": "thread.visit",
        "commandId": command_id,
        "threadId": thread_id,
        "visitedAt": visited_at,
        "opened": true,
    })
}

/// `thread.settle`: moves a finished thread out of the active list.
#[must_use]
pub fn thread_settle(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.settle", "commandId": command_id, "threadId": thread_id })
}

/// `thread.archive`.
#[must_use]
pub fn thread_archive(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.archive", "commandId": command_id, "threadId": thread_id })
}

/// `run.interrupt`: stops a thread's active run.
#[must_use]
pub fn run_interrupt(command_id: &str, thread_id: &str, run_id: &str) -> Value {
    json!({
        "type": "run.interrupt",
        "commandId": command_id,
        "threadId": thread_id,
        "runId": run_id,
    })
}

/// The `projects.mutate` `project.create` payload.
#[must_use]
pub fn project_create(
    command_id: &str,
    project_id: &str,
    title: &str,
    workspace_root: &str,
) -> Value {
    json!({
        "type": "project.create",
        "commandId": command_id,
        "projectId": project_id,
        "title": title,
        "workspaceRoot": workspace_root,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_contracts::orchestration_v2::OrchestrationV2Command;

    fn model() -> ModelSelection {
        ModelSelection {
            instance_id: "devReplay".into(),
            model: "showcase".into(),
        }
    }

    #[test]
    fn built_commands_decode_as_contract_commands() {
        let mut answers = Map::new();
        answers.insert("q1".into(), json!("Yes"));
        let cases = [
            (
                "thread.create",
                thread_create(
                    "cmd-1",
                    "thread-1",
                    "project-1",
                    "Hello",
                    &model(),
                    RuntimeMode::ApprovalRequired,
                ),
            ),
            (
                "message.dispatch",
                message_dispatch("cmd-2", "thread-1", "message-1", "Say hi", None),
            ),
            (
                "message.dispatch with a model",
                message_dispatch("cmd-7", "thread-1", "message-2", "Again", Some(&model())),
            ),
            (
                "thread.runtime-mode.set",
                thread_runtime_mode_set("cmd-8", "thread-1", RuntimeMode::AutoAcceptEdits),
            ),
            (
                "runtime-request.respond decision",
                runtime_request_respond(
                    "cmd-9",
                    "thread-1",
                    "request-1",
                    &RuntimeResponse::Decision(ApprovalDecision::AcceptForSession),
                ),
            ),
            (
                "runtime-request.respond answers",
                runtime_request_respond(
                    "cmd-10",
                    "thread-1",
                    "request-2",
                    &RuntimeResponse::Answers(answers),
                ),
            ),
            ("thread.archive", thread_archive("cmd-3", "thread-1")),
            (
                "thread.visit",
                thread_visit("cmd-4", "thread-1", &now_iso().unwrap()),
            ),
            ("thread.settle", thread_settle("cmd-5", "thread-1")),
            ("run.interrupt", run_interrupt("cmd-6", "thread-1", "run-1")),
        ];
        let mut checked = 0;
        for (name, command) in cases {
            let decoded: Result<OrchestrationV2Command, _> =
                serde_json::from_value(command.clone());
            assert!(decoded.is_ok(), "case {name}: {decoded:?}");
            let round_trip = serde_json::to_value(decoded.unwrap()).unwrap();
            assert_eq!(round_trip["type"], command["type"], "case {name}");
            assert_eq!(round_trip["commandId"], command["commandId"], "case {name}");
            checked += 1;
        }
        assert_eq!(checked, 10);
        let dispatched = message_dispatch("c", "t", "m", "x", Some(&model()));
        assert_eq!(dispatched["modelSelection"]["model"], "showcase");
        let respond = runtime_request_respond(
            "c",
            "t",
            "r",
            &RuntimeResponse::Decision(ApprovalDecision::Decline),
        );
        assert_eq!(respond["decision"], "decline");
        assert!(respond.get("answers").is_none());
    }

    #[test]
    fn runtime_modes_round_trip_their_literals() {
        for mode in RuntimeMode::ALL {
            assert_eq!(RuntimeMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(
            RuntimeMode::parse("auto"),
            Some(RuntimeMode::AutoAcceptEdits)
        );
        assert_eq!(RuntimeMode::parse("nope"), None);
    }

    #[test]
    fn ids_are_fresh_v4_uuids() {
        let first = uuid_v4().unwrap();
        let second = uuid_v4().unwrap();
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        assert_eq!(&first[14..15], "4", "version nibble of {first}");
        assert!(
            matches!(&first[19..20], "8" | "9" | "a" | "b"),
            "variant nibble of {first}"
        );
        assert!(new_id("thread").unwrap().starts_with("thread-"));
    }
}
