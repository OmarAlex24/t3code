//! Builders for the orchestration commands a client dispatches, as the wire JSON the contract
//! decodes (`OrchestrationV2Command`), plus fresh client-side ids.

use serde_json::{Map, Value, json};

use crate::context_references::{sanitize_context_label, to_kind_scoped_context_id};
use crate::error::ClientError;

/// How much a thread's agent may do without asking (`OrchestrationV2RuntimeMode`), the four the
/// web composer's Permissions offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeMode {
    /// Every command and edit asks first.
    ApprovalRequired,
    /// Edits go through; commands ask.
    AutoAcceptEdits,
    /// Supported providers approve routine actions; others still ask.
    Auto,
    /// Nothing asks.
    FullAccess,
}

impl RuntimeMode {
    /// Every mode, most guarded first (`runtimeModeConfig`'s order).
    pub const ALL: [Self; 4] = [
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    /// The wire literal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }

    /// The label a picker shows (`runtimeModeConfig`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    /// What it lets the agent do (`runtimeModeConfig`).
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Ask before commands and file changes.",
            Self::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
            Self::Auto => "Supported providers approve routine actions; others still ask.",
            Self::FullAccess => "Allow commands and edits without prompts.",
        }
    }

    /// Parses a wire literal.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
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

/// The provider instance and model a thread runs on, with the model options picked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSelection {
    /// The provider instance id (`server.getConfig` `providers[].instanceId`).
    pub instance_id: String,
    /// The model id.
    pub model: String,
    /// The model options by id (`{ "effort": "xhigh", "fastMode": true }`); `None` leaves them
    /// to the provider's defaults.
    pub options: Option<Map<String, Value>>,
}

impl ModelSelection {
    /// `model` on `instance_id`, with the provider's default options.
    #[must_use]
    pub fn new(instance_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            model: model.into(),
            options: None,
        }
    }

    /// Whether `other` names the same instance and model, whatever its options.
    #[must_use]
    pub fn same_model(&self, other: &Self) -> bool {
        self.instance_id == other.instance_id && self.model == other.model
    }

    /// The wire object (`ModelSelection`). Options go out in the canonical `[{ id, value }]`
    /// form the web client sends; only string and boolean values are valid selections.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = json!({ "instanceId": self.instance_id, "model": self.model });
        let options: Vec<Value> = self
            .options
            .iter()
            .flatten()
            .filter(|(id, value)| {
                !id.trim().is_empty()
                    && (value.is_boolean()
                        || value.as_str().is_some_and(|text| !text.trim().is_empty()))
            })
            .map(|(id, value)| json!({ "id": id, "value": value }))
            .collect();
        if !options.is_empty() {
            value["options"] = Value::Array(options);
        }
        value
    }

    /// Reads a wire `modelSelection` (a thread's, or a command's): `provider` stands in for an
    /// older `instanceId`, and options come as `[{ id, value }]` or the legacy `{ id: value }`.
    #[must_use]
    pub fn from_wire(selection: &Map<String, Value>) -> Option<Self> {
        let instance_id = selection
            .get("instanceId")
            .or_else(|| selection.get("provider"))?
            .as_str()?;
        let model = selection.get("model")?.as_str()?;
        let options: Map<String, Value> = match selection.get("options") {
            Some(Value::Array(entries)) => entries
                .iter()
                .filter_map(|entry| {
                    Some((
                        entry.get("id")?.as_str()?.to_owned(),
                        entry.get("value")?.clone(),
                    ))
                })
                .collect(),
            Some(Value::Object(entries)) => entries.clone(),
            _ => Map::new(),
        };
        Some(Self {
            instance_id: instance_id.to_owned(),
            model: model.to_owned(),
            options: Some(options).filter(|options| !options.is_empty()),
        })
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

/// TS `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`: the largest image a message may carry.
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// The image type `bytes` hold, by their signature, when it is one a message may carry
/// (`PROVIDER_SEND_TURN_SUPPORTED_IMAGE_MIME_TYPES`).
#[must_use]
pub fn image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// One image waiting to be sent: what is uploaded before the message goes out, and what a
/// failed send hands back to the composer.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingImageAttachment {
    /// Its local id (`ComposerImageAttachment.id`), which names its chip in the prompt.
    pub id: String,
    /// The file name it is sent under.
    pub name: String,
    /// Its `image/*` type, read from its bytes.
    pub mime_type: String,
    /// The file.
    pub bytes: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for PendingImageAttachment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingImageAttachment")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

impl PendingImageAttachment {
    /// `bytes` as an attachment named `name`, when they are an image a message may carry
    /// (PNG, JPEG, WebP or GIF, at most `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`); else why not.
    pub fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "{name} is larger than {} MB, the most an image may be.",
                MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let Some(mime_type) = image_mime_type(&bytes) else {
            return Err(format!(
                "{name} can't be attached: only PNG, JPEG, WebP and GIF images can."
            ));
        };
        Ok(Self {
            id: uuid_v4().map_err(|error| format!("Could not attach {name}: {error}"))?,
            name: name.to_owned(),
            mime_type: mime_type.to_owned(),
            bytes: bytes.into(),
        })
    }

    /// The id of the chip that names it in the prompt (`imageContextReference`): `image_<id>`.
    #[must_use]
    pub fn context_id(&self) -> String {
        to_kind_scoped_context_id("image", &self.id)
    }
}

/// An image the server holds (`ChatImageAttachment`), as a message carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatImageAttachmentRef {
    /// The id `attachments.createUploadUrl` gave it.
    pub id: String,
    /// Its file name.
    pub name: String,
    /// Its `image/*` type.
    pub mime_type: String,
    /// Its size.
    pub size_bytes: usize,
}

impl ChatImageAttachmentRef {
    /// The wire JSON.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "type": "image",
            "id": self.id,
            "name": self.name,
            "mimeType": self.mime_type,
            "sizeBytes": self.size_bytes,
        })
    }
}

/// An uploaded image with the chip that names it in the prompt (`BoundComposerAttachment`): the
/// message carries the attachment, and its `context` a record binding the chip to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundImageAttachment {
    /// The uploaded image.
    pub attachment: ChatImageAttachmentRef,
    /// The chip's id ([`PendingImageAttachment::context_id`]).
    pub context_id: String,
}

impl BoundImageAttachment {
    /// `attachmentContextRecord`: the `ImageContextRecord`, keyed in the web's order.
    #[must_use]
    pub fn context_record(&self) -> Value {
        let attachment = &self.attachment;
        json!({
            "version": 1,
            "contextId": self.context_id,
            "label": sanitize_context_label(&attachment.name, "image"),
            "attachmentId": attachment.id,
            "name": attachment.name,
            "mimeType": attachment.mime_type,
            "sizeBytes": attachment.size_bytes,
            "kind": "image",
        })
    }
}

/// How a message meets the run already going (`ComposerDispatchMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchMode {
    /// No run is going: it starts one.
    Auto,
    /// It steers the running turn (`deliveryIntent: "steer"`).
    Steer,
    /// It waits for the running turn to end (`queue_after_active`).
    Queue,
}

impl DispatchMode {
    /// `resolveComposerDispatchMode`: `Auto` while nothing runs; else `follow_up`
    /// (`followUpBehavior`'s `Steer` or `Queue`), the other one with the alternate modifier
    /// (`⌘`/`Ctrl`), and always a queue while the turn cannot take steering.
    #[must_use]
    pub fn resolve(running: bool, follow_up: Self, alternate: bool, can_steer: bool) -> Self {
        if !running {
            return Self::Auto;
        }
        if !can_steer || (follow_up == Self::Queue) != alternate {
            Self::Queue
        } else {
            Self::Steer
        }
    }
}

/// `message.dispatch` of a user prompt, with the images already uploaded for it: each rides in
/// `attachments` and, as `buildMessageContext` binds them, in `context` (left out without
/// images, as older servers refuse it). `model` switches the thread's model for this run on.
/// While a run is going, `mode` steers it or queues behind it as `dispatchThreadMessage` words
/// them. `Auto` leaves `deliveryIntent` out: with no run going the server reads that as `auto`,
/// and older servers refuse the field.
#[must_use]
pub fn message_dispatch(
    command_id: &str,
    thread_id: &str,
    message_id: &str,
    text: &str,
    images: &[BoundImageAttachment],
    model: Option<&ModelSelection>,
    mode: DispatchMode,
) -> Value {
    let attachments: Vec<Value> = images
        .iter()
        .map(|image| image.attachment.to_value())
        .collect();
    let mut command = json!({
        "type": "message.dispatch",
        "createdBy": "user",
        "creationSource": "web",
        "commandId": command_id,
        "threadId": thread_id,
        "messageId": message_id,
        "text": text,
        "attachments": attachments,
        "dispatchMode": { "type": if mode == DispatchMode::Queue {
            "queue_after_active"
        } else {
            "start_immediately"
        } },
    });
    if !images.is_empty() {
        let records: Vec<Value> = images
            .iter()
            .map(BoundImageAttachment::context_record)
            .collect();
        command["context"] = json!({ "version": 1, "records": records });
    }
    if mode == DispatchMode::Steer {
        command["deliveryIntent"] = json!("steer");
    }
    // An empty selection would be refused; the thread's own model applies instead.
    if let Some(model) =
        model.filter(|model| !model.instance_id.is_empty() && !model.model.is_empty())
    {
        command["modelSelection"] = model.to_value();
    }
    command
}

/// Adds composer context `records` (a reply's `response` records) to a `message.dispatch`
/// wire, after any image records.
pub fn append_context_records(command: &mut Value, records: &[Value]) {
    if records.is_empty() {
        return;
    }
    let context = command.as_object_mut().map(|command| {
        command
            .entry("context")
            .or_insert_with(|| json!({ "version": 1, "records": [] }))
    });
    if let Some(list) = context
        .and_then(|context| context.get_mut("records"))
        .and_then(Value::as_array_mut)
    {
        list.extend(records.iter().cloned());
    }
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

/// `thread.unsettle`: brings a settled thread back to the inbox.
#[must_use]
pub fn thread_unsettle(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.unsettle", "commandId": command_id, "threadId": thread_id, "reason": "user" })
}

/// `thread.snooze`: hides the thread on the Snoozed shelf until `snoozed_until` (an ISO instant).
#[must_use]
pub fn thread_snooze(command_id: &str, thread_id: &str, snoozed_until: &str) -> Value {
    json!({
        "type": "thread.snooze",
        "commandId": command_id,
        "threadId": thread_id,
        "snoozedUntil": snoozed_until,
    })
}

/// `thread.unsnooze`: wakes a snoozed thread now.
#[must_use]
pub fn thread_unsnooze(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.unsnooze", "commandId": command_id, "threadId": thread_id, "reason": "user" })
}

/// `thread.archive`.
#[must_use]
pub fn thread_archive(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.archive", "commandId": command_id, "threadId": thread_id })
}

/// `thread.unarchive`: brings an archived thread back to the list.
#[must_use]
pub fn thread_unarchive(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.unarchive", "commandId": command_id, "threadId": thread_id })
}

/// `thread.fork` from a run (`forkThreadFromRun`): `target_thread_id` continues
/// `source_thread_id`'s conversation up to the end of `run_id`.
#[must_use]
pub fn thread_fork(
    command_id: &str,
    source_thread_id: &str,
    target_thread_id: &str,
    run_id: &str,
    title: &str,
) -> Value {
    json!({
        "type": "thread.fork",
        "commandId": command_id,
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": source_thread_id,
        "targetThreadId": target_thread_id,
        "sourcePoint": { "type": "run", "runId": run_id },
        "title": title,
    })
}

/// `thread.fork` into a hidden side chat (`forkSideChat`): from the thread's latest stable
/// point, which works while it runs, titled `Side chat` for every viewer.
#[must_use]
pub fn thread_fork_side_chat(
    command_id: &str,
    source_thread_id: &str,
    target_thread_id: &str,
) -> Value {
    json!({
        "type": "thread.fork",
        "commandId": command_id,
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": source_thread_id,
        "targetThreadId": target_thread_id,
        "sourcePoint": { "type": "latest_stable" },
        "sideChat": true,
        "title": "Side chat",
    })
}

/// `thread.delete`: removes a thread and its history for good.
#[must_use]
pub fn thread_delete(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.delete", "commandId": command_id, "threadId": thread_id })
}

/// `thread.pin`, without an `orderKey`: the server places it.
#[must_use]
pub fn thread_pin(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.pin", "commandId": command_id, "threadId": thread_id })
}

/// `thread.unpin`.
#[must_use]
pub fn thread_unpin(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.unpin", "commandId": command_id, "threadId": thread_id })
}

/// `thread.metadata.update` carrying only a new `title`: a rename. The contract wants it trimmed
/// and non-empty.
#[must_use]
pub fn thread_rename(command_id: &str, thread_id: &str, title: &str) -> Value {
    json!({
        "type": "thread.metadata.update",
        "commandId": command_id,
        "threadId": thread_id,
        "title": title,
    })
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

    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0";

    fn model() -> ModelSelection {
        ModelSelection::new("devReplay", "showcase")
    }

    fn opus_xhigh() -> ModelSelection {
        let mut options = Map::new();
        options.insert("effort".into(), json!("xhigh"));
        options.insert("fastMode".into(), json!(true));
        ModelSelection {
            options: Some(options),
            ..ModelSelection::new("claudeAgent", "claude-opus-5-5")
        }
    }

    #[test]
    fn a_fork_from_a_reply_is_nightlys_thread_fork_at_its_run() {
        assert_eq!(
            thread_fork("c", "src", "dst", "run-7", "Share links fork"),
            json!({
                "type": "thread.fork", "commandId": "c", "createdBy": "user",
                "creationSource": "web", "sourceThreadId": "src", "targetThreadId": "dst",
                "sourcePoint": { "type": "run", "runId": "run-7" }, "title": "Share links fork",
            })
        );
    }

    #[test]
    fn picked_options_reach_the_wire_and_decode_as_contract_commands() {
        assert_eq!(
            opus_xhigh().to_value(),
            json!({
                "instanceId": "claudeAgent", "model": "claude-opus-5-5",
                "options": [{ "id": "effort", "value": "xhigh" }, { "id": "fastMode", "value": true }]
            })
        );
        assert_eq!(
            model().to_value(),
            json!({ "instanceId": "devReplay", "model": "showcase" }),
            "no options key without options"
        );
        let mut gemini = ModelSelection::new("antigravity", "gemini-4-neon");
        let mut thought = Map::new();
        thought.insert("thought_level".into(), json!("xhigh"));
        thought.insert("bad".into(), json!(3));
        gemini.options = Some(thought);
        assert_eq!(
            gemini.to_value()["options"],
            json!([{ "id": "thought_level", "value": "xhigh" }]),
            "only string and boolean values are selections"
        );
        for command in [
            thread_create("c1", "t1", "p1", "Hi", &opus_xhigh(), RuntimeMode::Auto),
            message_dispatch(
                "c2",
                "t1",
                "m1",
                "Go",
                &[],
                Some(&opus_xhigh()),
                DispatchMode::Auto,
            ),
        ] {
            assert_eq!(
                command["modelSelection"]["options"][0],
                json!({ "id": "effort", "value": "xhigh" })
            );
            let decoded: OrchestrationV2Command = serde_json::from_value(command.clone()).unwrap();
            let round_trip = serde_json::to_value(decoded).unwrap();
            assert_eq!(round_trip["modelSelection"], command["modelSelection"]);
        }
        assert_eq!(
            thread_create("c1", "t1", "p1", "Hi", &model(), RuntimeMode::Auto)["runtimeMode"],
            "auto"
        );
    }

    #[test]
    fn a_message_carries_its_uploaded_images_and_their_chips_as_the_contract_decodes_them() {
        let pending =
            PendingImageAttachment::from_bytes("image.png", PNG_SIGNATURE.to_vec()).expect("a png");
        let context_id = pending.context_id();
        assert_eq!(context_id, format!("image_{}", pending.id));
        let shot = BoundImageAttachment {
            attachment: ChatImageAttachmentRef {
                id: "att_1".into(),
                name: "image.png".into(),
                mime_type: "image/png".into(),
                size_bytes: 168_000,
            },
            context_id: context_id.clone(),
        };
        let text = format!(
            "Compare {} with the design",
            crate::context_references::format_composer_context_reference(
                "image",
                &context_id,
                "image.png"
            )
        );
        let command = message_dispatch("c1", "t1", "m1", &text, &[shot], None, DispatchMode::Auto);
        assert_eq!(
            command["attachments"],
            json!([{
                "type": "image", "id": "att_1", "name": "image.png",
                "mimeType": "image/png", "sizeBytes": 168_000
            }])
        );
        assert_eq!(
            command["text"],
            format!("Compare ![image.png](t3-context://v1/image/{context_id}) with the design")
        );
        let record = json!({
            "version": 1, "contextId": context_id, "label": "image.png", "attachmentId": "att_1",
            "name": "image.png", "mimeType": "image/png", "sizeBytes": 168_000, "kind": "image",
        });
        assert_eq!(
            command["context"],
            json!({ "version": 1, "records": [record] })
        );
        let keys: Vec<&str> = command["context"]["records"][0]
            .as_object()
            .expect("a record")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "version",
                "contextId",
                "label",
                "attachmentId",
                "name",
                "mimeType",
                "sizeBytes",
                "kind"
            ],
            "attachmentContextRecord's order"
        );
        let decoded: OrchestrationV2Command = serde_json::from_value(command.clone()).unwrap();
        let round_trip = serde_json::to_value(decoded).unwrap();
        for field in ["text", "attachments", "context"] {
            assert_eq!(
                round_trip[field], command[field],
                "{field} survives the contract"
            );
        }
        let plain = message_dispatch("c1", "t1", "m1", "Go", &[], None, DispatchMode::Auto);
        assert_eq!(plain["attachments"], json!([]));
        assert!(plain.get("context").is_none(), "no images, no context");
    }

    #[test]
    fn a_follow_up_steers_or_queues_behind_the_running_turn() {
        use DispatchMode::{Auto, Queue, Steer};
        assert_eq!(DispatchMode::resolve(false, Steer, true, true), Auto);
        assert_eq!(
            DispatchMode::resolve(true, Steer, false, true),
            Steer,
            "steer by default"
        );
        assert_eq!(
            DispatchMode::resolve(true, Steer, true, true),
            Queue,
            "⌘ does the other"
        );
        assert_eq!(DispatchMode::resolve(true, Queue, false, true), Queue);
        assert_eq!(DispatchMode::resolve(true, Queue, true, true), Steer);
        assert_eq!(
            DispatchMode::resolve(true, Steer, false, false),
            Queue,
            "a turn that cannot steer queues"
        );

        let send = |mode| message_dispatch("c", "t", "m", "Also this", &[], None, mode);
        let (auto, steer, queue) = (send(Auto), send(Steer), send(Queue));
        assert_eq!(auto["dispatchMode"], json!({ "type": "start_immediately" }));
        assert!(auto.get("deliveryIntent").is_none());
        assert_eq!(
            steer["dispatchMode"],
            json!({ "type": "start_immediately" })
        );
        assert_eq!(steer["deliveryIntent"], "steer");
        assert_eq!(
            queue["dispatchMode"],
            json!({ "type": "queue_after_active" })
        );
        assert!(queue.get("deliveryIntent").is_none());
        for command in [steer, queue] {
            let decoded: OrchestrationV2Command = serde_json::from_value(command.clone()).unwrap();
            let round_trip = serde_json::to_value(decoded).unwrap();
            assert_eq!(round_trip["dispatchMode"], command["dispatchMode"]);
            assert_eq!(
                round_trip.get("deliveryIntent"),
                command.get("deliveryIntent")
            );
        }
    }

    #[test]
    fn image_types_are_read_from_their_signatures() {
        assert_eq!(image_mime_type(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(
            image_mime_type(&[0xff, 0xd8, 0xff, 0xe0]),
            Some("image/jpeg")
        );
        assert_eq!(image_mime_type(b"GIF89a.."), Some("image/gif"));
        assert_eq!(image_mime_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(
            image_mime_type(b"II*\0tiff"),
            None,
            "TIFF is converted first"
        );
        assert_eq!(image_mime_type(b""), None);
    }

    #[test]
    fn wire_selections_read_both_option_forms() {
        let canonical = json!({
            "instanceId": "claudeAgent", "model": "claude-opus-5-5",
            "options": [{ "id": "effort", "value": "xhigh" }, { "id": "fastMode", "value": true }]
        });
        assert_eq!(
            ModelSelection::from_wire(canonical.as_object().unwrap()),
            Some(opus_xhigh())
        );
        let legacy = json!({
            "provider": "claudeAgent", "model": "claude-opus-5-5",
            "options": { "effort": "xhigh", "fastMode": true }
        });
        assert_eq!(
            ModelSelection::from_wire(legacy.as_object().unwrap()),
            Some(opus_xhigh())
        );
        let bare = json!({ "instanceId": "devReplay", "model": "showcase", "options": [] });
        assert_eq!(
            ModelSelection::from_wire(bare.as_object().unwrap()),
            Some(model())
        );
        assert!(ModelSelection::from_wire(json!({ "model": "x" }).as_object().unwrap()).is_none());
        assert!(opus_xhigh().same_model(&ModelSelection::new("claudeAgent", "claude-opus-5-5")));
        assert!(!opus_xhigh().same_model(&model()));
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
                message_dispatch(
                    "cmd-2",
                    "thread-1",
                    "message-1",
                    "Say hi",
                    &[],
                    None,
                    DispatchMode::Auto,
                ),
            ),
            (
                "message.dispatch with a model",
                message_dispatch(
                    "cmd-7",
                    "thread-1",
                    "message-2",
                    "Again",
                    &[],
                    Some(&model()),
                    DispatchMode::Auto,
                ),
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
            ("thread.unsettle", thread_unsettle("cmd-7", "thread-1")),
            ("run.interrupt", run_interrupt("cmd-6", "thread-1", "run-1")),
            ("thread.unarchive", thread_unarchive("cmd-11", "thread-1")),
            ("thread.delete", thread_delete("cmd-12", "thread-1")),
            ("thread.pin", thread_pin("cmd-13", "thread-1")),
            ("thread.unpin", thread_unpin("cmd-14", "thread-1")),
            (
                "thread.metadata.update",
                thread_rename("cmd-15", "thread-1", "Ship the share links"),
            ),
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
        assert_eq!(checked, 16);
        let dispatched =
            message_dispatch("c", "t", "m", "x", &[], Some(&model()), DispatchMode::Auto);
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

    /// The sidebar's thread actions, field for field as `OrchestrationV2Command` declares them in
    /// `packages/contracts/src/orchestrationV2.ts`, and unchanged by the Rust contract's round trip.
    #[test]
    fn thread_actions_match_the_contract_payloads() {
        let cases = [
            (
                thread_pin("c1", "t1"),
                json!({ "type": "thread.pin", "commandId": "c1", "threadId": "t1" }),
            ),
            (
                thread_unpin("c2", "t1"),
                json!({ "type": "thread.unpin", "commandId": "c2", "threadId": "t1" }),
            ),
            (
                thread_rename("c3", "t1", "Ship the share links"),
                json!({
                    "type": "thread.metadata.update", "commandId": "c3", "threadId": "t1",
                    "title": "Ship the share links"
                }),
            ),
            (
                thread_archive("c4", "t1"),
                json!({ "type": "thread.archive", "commandId": "c4", "threadId": "t1" }),
            ),
            (
                thread_unarchive("c5", "t1"),
                json!({ "type": "thread.unarchive", "commandId": "c5", "threadId": "t1" }),
            ),
            (
                thread_delete("c6", "t1"),
                json!({ "type": "thread.delete", "commandId": "c6", "threadId": "t1" }),
            ),
            (
                thread_snooze("c8", "t1", "2026-12-08T15:00:00.000Z"),
                json!({
                    "type": "thread.snooze", "commandId": "c8", "threadId": "t1",
                    "snoozedUntil": "2026-12-08T15:00:00.000Z"
                }),
            ),
            (
                thread_unsnooze("c9", "t1"),
                json!({
                    "type": "thread.unsnooze", "commandId": "c9", "threadId": "t1",
                    "reason": "user"
                }),
            ),
        ];
        for (built, wire) in cases {
            assert_eq!(built, wire);
            let decoded: OrchestrationV2Command = serde_json::from_value(built.clone())
                .unwrap_or_else(|error| panic!("{} decodes: {error}", wire["type"]));
            assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
        }
        assert!(
            serde_json::from_value::<OrchestrationV2Command>(thread_rename("c7", "t1", "  "))
                .is_err(),
            "a blank title is no rename"
        );
    }

    #[test]
    fn runtime_modes_round_trip_their_literals() {
        for mode in RuntimeMode::ALL {
            assert_eq!(RuntimeMode::parse(mode.as_str()), Some(mode));
            let wire: t3_contracts::orchestration_v2::projections::OrchestrationV2RuntimeMode =
                serde_json::from_value(json!(mode.as_str())).unwrap();
            assert_eq!(serde_json::to_value(wire).unwrap(), json!(mode.as_str()));
        }
        assert_eq!(RuntimeMode::parse("auto"), Some(RuntimeMode::Auto));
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
