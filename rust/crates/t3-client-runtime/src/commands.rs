//! Builders for the orchestration commands a client dispatches, as the wire JSON the contract
//! decodes (`OrchestrationV2Command`), plus fresh client-side ids.

use serde_json::{Value, json};

use crate::error::ClientError;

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

/// `thread.create` on the default runtime and interaction modes, with no worktree.
#[must_use]
pub fn thread_create(
    command_id: &str,
    thread_id: &str,
    project_id: &str,
    title: &str,
    model: &ModelSelection,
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
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

/// `message.dispatch` of a user prompt that starts a run right away.
#[must_use]
pub fn message_dispatch(command_id: &str, thread_id: &str, message_id: &str, text: &str) -> Value {
    json!({
        "type": "message.dispatch",
        "createdBy": "user",
        "creationSource": "web",
        "commandId": command_id,
        "threadId": thread_id,
        "messageId": message_id,
        "text": text,
        "attachments": [],
        "dispatchMode": { "type": "start_immediately" },
    })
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
        let cases = [
            (
                "thread.create",
                thread_create("cmd-1", "thread-1", "project-1", "Hello", &model()),
            ),
            (
                "message.dispatch",
                message_dispatch("cmd-2", "thread-1", "message-1", "Say hi"),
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
        assert_eq!(checked, 6);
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
